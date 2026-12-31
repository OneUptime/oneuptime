# Secretos

Un OneUptime autoalojado guarda sus credenciales cifradas con una sola clave, `ENCRYPTION_SECRET`. Guarda una copia de ella con tus copias de seguridad: una copia de seguridad restaurada sin ella lee vacías todas las credenciales que contiene. Esta página enumera todos los secretos de una instalación, qué protege cada uno, qué rompe cambiarlo y cómo cambiarlo.

:::cards
- [ENCRYPTION_SECRET](#encryption_secret): Qué protege, y dónde se define.
- [Cómo lo comprueba OneUptime](#cómo-lo-comprueba-oneuptime): Un texto conocido en la base de datos, que se lee en cada arranque.
- [Cuando no coincide](#cuando-encryption_secret-no-coincide-con-la-base-de-datos): Vuelve a ponerle el valor con el que se escribieron los datos.
- [Rotar ENCRYPTION_SECRET](#rotar-encryption_secret): Un comando en Docker Compose, un Job en Kubernetes.
- [Los demás secretos](#los-demás-secretos): La clave del clúster, las claves de sondas y de Runners, las contraseñas de los almacenes de datos y las claves VAPID y de Let's Encrypt.
:::

## ENCRYPTION_SECRET

`ENCRYPTION_SECRET` cifra todas las credenciales que guarda OneUptime: los ajustes de SMTP, de Twilio y del proveedor de correo del servidor, los secretos de cliente del inicio de sesión único, los secretos de los monitores, las variables de los flujos de trabajo, los tokens de las integraciones y las claves privadas de los certificados que OneUptime obtiene de Let's Encrypt. También es la clave de cada hash de contraseña, y del hash por el que se busca cada clave de API, de sonda, de Runner, de agente y de ingesta.

| Instalación | Dónde se define |
| --- | --- |
| Docker Compose | `ENCRYPTION_SECRET` en `config.env`. `npm start` le da un valor aleatorio en una instalación nueva. |
| Kubernetes | `encryptionSecret` en tus valores de Helm, o la clave `encryption-secret` del Secret `<release>-secrets` que crea el chart, o `externalSecrets.encryptionSecret` para un Secret propio. |

Nunca lo cambies editando solo el valor en una instalación que guarda credenciales: todas ellas pasan a leerse vacías. [Rótalo](#rotar-encryption_secret) en su lugar.

## Cómo lo comprueba OneUptime

La base de datos guarda un texto conocido, cifrado con `ENCRYPTION_SECRET` la primera vez que arranca OneUptime. Cada arranque lo lee, con un solo descifrado:

- **Se descifra**: no hay nada que decir.
- **No se descifra**: OneUptime no arranca, así que no se escribe nada con la clave equivocada. Su registro dice por qué, en una línea, con cualquier `LOG_LEVEL` salvo `OFF`, y también lo dicen `npm run doctor` y `diagnose.sh`.

Una instalación que ejecutaba una versión anterior a esta comprobación aún no tiene texto conocido. En su lugar, su primer arranque lee una muestra de las credenciales que guarda, y escribe el texto conocido solo cuando todas ellas se descifran con `ENCRYPTION_SECRET`. Cuando no es así, la página **Estado de OneUptime** del Admin Dashboard y el registro dicen que `ENCRYPTION_SECRET` no es la clave, y OneUptime arranca de todos modos.

`npm run restore` comprueba una copia de seguridad de la misma manera antes de cambiar nada, y la restauración de la Edición Enterprise te pide que marques una casilla antes de restaurar una copia de seguridad hecha con otro `ENCRYPTION_SECRET`.

## Cuando ENCRYPTION_SECRET no coincide con la base de datos

OneUptime dice:

> ENCRYPTION_SECRET no es la clave con la que se cifró esta base de datos: las credenciales guardadas se leen vacías, los inicios de sesión con contraseña fallan y las claves de API, de sonda y de ingesta no coinciden.

Esto ocurre cuando `ENCRYPTION_SECRET` cambió después de escribirse los datos: un traslado a un servidor nuevo con un `config.env` nuevo, una copia de seguridad restaurada en otra instalación, una reinstalación de Helm que creó un Secret `<release>-secrets` nuevo, o una errata.

:::steps
### Encontrar el valor con el que se escribieron los datos

Búscalo en tu copia de seguridad de `config.env`, en tu almacén de secretos o en el Secret de la release que escribió los datos:

```bash
kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d
```

En el [inicio rápido independiente](/docs/installation/docker-compose#inicio-rápido-independiente-sin-clonar-sin-nodejs), búscalo en tu copia de seguridad de su `.env`, si este definía `ENCRYPTION_SECRET`, o en `oneuptime-secrets.tar`, [su copia de seguridad](/docs/installation/docker-compose#hacer-copia-de-seguridad-del-inicio-rápido) del volumen `server-secrets`, donde el inicio rápido guarda la clave. Esto la muestra a partir de la copia de seguridad:

```bash
tar -x -O -f oneuptime-secrets.tar oneuptime-secrets/ENCRYPTION_SECRET
```

### Volver a poner ENCRYPTION_SECRET en ese valor

Con Docker Compose, ponlo en `config.env` y ejecuta `npm start`. Con Kubernetes, ponle ese valor a `encryptionSecret` (o al Secret que le das al chart) y ejecuta `helm upgrade`. Cuando `ENCRYPTION_SECRET_FILE` nombra un archivo, OneUptime lee la clave de ese archivo en su lugar, y solo al arrancar: pon el valor en ese archivo, o en el almacén de secretos del que viene, y luego reinicia OneUptime (`npm start`, o `kubectl rollout restart deployment -n <namespace>`).

En el inicio rápido independiente, ponlo en `ENCRYPTION_SECRET` en el `.env` junto a `compose.quickstart.yml` y ejecuta `docker compose -f compose.quickstart.yml up -d --force-recreate app ingress`: su `init-secrets` lo escribe en el volumen `server-secrets` antes de que OneUptime arranque.
:::

Sin ese valor, las credenciales guardadas no se pueden volver a leer. Para arrancar OneUptime de todos modos con la clave que tiene, define `ALLOW_ENCRYPTION_SECRET_MISMATCH=true`: en `config.env` con Docker Compose, o en el `extraEnv` del chart con Kubernetes:

```yaml title="values.yaml"
extraEnv:
  - name: ALLOW_ENCRYPTION_SECRET_MISMATCH
    value: "true"
```

En el inicio rápido independiente, define `ALLOW_ENCRYPTION_SECRET_MISMATCH=true` en el `.env` junto a `compose.quickstart.yml` y después ejecuta `docker compose -f compose.quickstart.yml up -d`.

OneUptime arranca entonces, dice en cada arranque que la clave no coincide y cifra lo que escribe a partir de ese momento con la clave que tiene. Vuelve a introducir cada credencial guardada, y crea nuevas claves de API, de sonda y de ingesta. Quita el ajuste en cuanto `ENCRYPTION_SECRET` sea el correcto: una mezcla de valores con dos claves es más difícil de recuperar que cualquiera de ellas. Cuando la clave con la que se escribieron los datos se haya perdido para siempre, termina en su lugar con un paso deliberado: haz que la clave que tiene OneUptime sea la de la base de datos. Te pide que escribas `adopt`, escribe la comprobación de clave de la base de datos con esa clave, para que OneUptime la vuelva a comprobar en cada arranque, y muestra los valores guardados que siguen sin descifrarse con ella, por tabla, columna y fila: esas son las credenciales que hay que volver a introducir. Después quita el ajuste, y el hallazgo **Secreto de cifrado** de **Estado de OneUptime** desaparece:

:::tabs
@tab Docker Compose
Desde la carpeta en la que se instaló OneUptime, mira primero lo que muestra y luego haz que la clave sea la de la base de datos:

```bash
npm run adopt-encryption-secret
npm run adopt-encryption-secret -- --apply
```

Después quita `ALLOW_ENCRYPTION_SECRET_MISMATCH` de `config.env` y ejecuta `npm start`.
@tab Kubernetes
Pulsa **Adoptar ENCRYPTION_SECRET** en ese hallazgo. En una base de datos grande, su lista puede detenerse a los 20 segundos: el ensayo en un pod de la aplicación muestra todos los valores y no cambia nada:

```bash
kubectl exec deploy/<release>-app -n <namespace> -- oneuptime adopt-encryption-secret --database-only
```

Después quita `ALLOW_ENCRYPTION_SECRET_MISMATCH` de `extraEnv` y ejecuta `helm upgrade`.
:::

En el inicio rápido independiente, pulsa **Adoptar ENCRYPTION_SECRET** en ese hallazgo, después quita `ALLOW_ENCRYPTION_SECRET_MISMATCH` del `.env` junto a `compose.quickstart.yml` y ejecuta `docker compose -f compose.quickstart.yml up -d`.

## Rotar ENCRYPTION_SECRET

Rota `ENCRYPTION_SECRET` cuando todavía sea el valor de ejemplo que trae `config.example.env`, o cuando pueda haberse filtrado. Una rotación ejecuta OneUptime con la clave nueva como `ENCRYPTION_SECRET` y la antigua como `ENCRYPTION_SECRET_PREVIOUS`, y después vuelve a cifrar cada valor guardado con la clave nueva:

- Mientras `ENCRYPTION_SECRET_PREVIOUS` está definido, OneUptime lee lo que cifró cualquiera de las dos claves y escribe solo con la nueva, así que sigue funcionando todo el tiempo, y un pod que se reinicia mientras tanto lo lee todo.
- Cada credencial guardada se descifra con la clave que la escribió y se vuelve a cifrar, tabla por tabla, en lotes pequeños. Los hashes de búsqueda de las claves de sondas, de Runners, de agentes, de ingesta, de monitores y de flujos de trabajo se vuelven a calcular a partir de las propias claves, así que siguen funcionando.
- Las contraseñas, las claves de API, la clave de API maestra, los tokens bearer de SCIM y los secretos de los feeds de listas de bloqueo se guardan solo como un hash de la clave, nunca como su texto, así que no se pueden volver a cifrar. Mientras `ENCRYPTION_SECRET_PREVIOUS` está definido, cada uno sigue funcionando, y su hash se vuelve a calcular con la clave nueva la primera vez que se usa.
- Se cierra la sesión de todos los usuarios, porque los tokens de inicio de sesión se firman con `ENCRYPTION_SECRET`, y todos los códigos de respaldo de la autenticación de dos factores dejan de funcionar: los usuarios vuelven a iniciar sesión y crean códigos de respaldo nuevos. Los enlaces de restablecimiento de contraseña y de verificación ya enviados también dejan de funcionar.
- Las excepciones, las detecciones de seguridad y los episodios que abren los incidentes y las alertas privados se agrupan por huellas creadas con `ENCRYPTION_SECRET`: los que llegan después de la rotación empiezan grupos nuevos en lugar de unirse a los de antes. Una búsqueda de las reproducciones de sesión de un usuario final encuentra las sesiones grabadas antes de la rotación solo mientras `ENCRYPTION_SECRET_PREVIOUS` está definido. Una solicitud de borrado por usuario borra las sesiones de la persona de antes y de después de la rotación, sea cual sea la clave suya que indique.
- Las copias de seguridad hechas antes de la rotación solo se restauran con la clave antigua. Guárdala con ellas.

Un ensayo no cambia nada: cuenta las filas que contienen valores cifrados, comprueba que una muestra de ellas se descifra con la clave antigua, y enumera las claves de API y los tokens de SCIM cuyo hash aún no se ha vuelto a calcular, y cuántos usuarios no han iniciado sesión desde entonces. Una rotación que se detiene a medias, por cualquier motivo, se vuelve a ejecutar de la misma manera, y continúa: lo que ya volvió a cifrar se lee con la clave nueva y se deja como está.

:::tabs
@tab Docker Compose
:::steps
### Ver lo que hace una rotación

Desde la carpeta en la que se instaló OneUptime:

```bash
npm run rotate-encryption-secret
```

Se detiene, sin cambiar nada, cuando `ENCRYPTION_SECRET` no es la clave con la que se cifró la base de datos.

### Rotar con un solo comando

```bash
npm run rotate-encryption-secret -- --apply
```

Pregunta antes de empezar. Después copia `config.env` a su lado, le da a `ENCRYPTION_SECRET` un valor aleatorio nuevo y a `ENCRYPTION_SECRET_PREVIOUS` el antiguo, reinicia OneUptime con ambos y vuelve a cifrar cada valor guardado con la clave nueva.

Cuando `ENCRYPTION_SECRET` se lee de un archivo (`ENCRYPTION_SECRET_FILE`), `npm run rotate-encryption-secret -- --apply` no cambia nada y muestra los pasos para rotarlo sin poner ninguna de las dos claves en `config.env`: copia la clave actual en un segundo archivo de secretos, móntalo para la aplicación, pon su ruta en `ENCRYPTION_SECRET_PREVIOUS_FILE`, en `config.env`, pon una clave nueva (`openssl rand -hex 32`) en el archivo que nombra `ENCRYPTION_SECRET_FILE` y vuelve a ejecutar `npm run rotate-encryption-secret -- --apply`. Cuando a la rotación ya no le quede ninguna clave de API ni ningún token de SCIM cuyo hash haya que volver a calcular, quita `ENCRYPTION_SECRET_PREVIOUS_FILE` de `config.env`, elimina el archivo de la clave antigua y ejecuta `npm start`.

### Quitar la clave antigua de config.env

Vuelve a ejecutar `npm run rotate-encryption-secret` de vez en cuando. Cuando ya no enumere ninguna clave de API ni ningún token de SCIM pendiente de volver a calcular su hash, o hayas creado nuevos para los que enumera, quita `ENCRYPTION_SECRET_PREVIOUS` de `config.env` y ejecuta `npm start`. Un usuario que no hubiera iniciado sesión para entonces inicia sesión después de restablecer su contraseña. Hasta que la rotación haya terminado, OneUptime no arranca sin la clave antigua: vuelve a ponerla y ejecuta de nuevo la rotación.
:::
@tab Kubernetes
:::steps
### Guardar la clave antigua en un Secret

Copia el valor con el que se ejecuta la release en un Secret propio. Con el Secret del propio chart:

```bash
kubectl create secret generic oneuptime-encryption-secret-previous -n <namespace> \
  --from-literal=encryption-secret="$(kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d)"
```

Con la clave en un archivo que nombra `ENCRYPTION_SECRET_FILE` (por ejemplo, montado desde un volumen CSI de Secrets Store), no necesitas copiar la clave antigua en un Secret de Kubernetes: guarda la clave antigua en un segundo archivo del mismo almacén de secretos (como `/mnt/secrets/encryption-secret-previous`) y haz que `encryptionSecretRotation.previousSecret.file` apunte a él en el paso siguiente.

### Ejecutar los pods con ambas claves

Define la clave nueva (`encryptionSecret`, o el Secret que nombra `externalSecrets.encryptionSecret`), nombra la antigua y actualiza:

```yaml title="values.yaml"
encryptionSecret: <the new key, from openssl rand -hex 32>
encryptionSecretRotation:
  previousSecret:
    existingSecret:
      name: oneuptime-encryption-secret-previous
      passwordKey: encryption-secret
```

Espera a que todos los pods ejecuten la nueva release: un pod que aún se ejecuta solo con la clave antigua escribe valores que la rotación tiene que volver a encontrar.

Con la clave en un archivo, que prevalece sobre `encryptionSecret`, deja `encryptionSecret` como está: haz que `encryptionSecretRotation.previousSecret.file` apunte al archivo montado que contiene la clave antigua (lo que define `ENCRYPTION_SECRET_PREVIOUS_FILE` y mantiene la clave antigua fuera de los Secrets de Kubernetes), actualiza y espera a que todos los pods ejecuten la nueva release. Después pon la clave nueva en el almacén de secretos del archivo y reinicia los pods, que solo leen el archivo al arrancar: `kubectl rollout restart deployment -n <namespace>`. El Job de rotación monta los mismos volúmenes de todo el chart y lee ambos archivos:

```yaml title="values.yaml"
encryptionSecretRotation:
  previousSecret:
    file: /mnt/secrets/encryption-secret-previous
```

### Ejecutar el Job de rotación

Actualiza una vez más con `encryptionSecretRotation.runJob: true`. El Job `<release>-rotate-encryption-secret-<revision>` vuelve a cifrar cada valor guardado con la clave nueva. Su registro dice lo que hizo, y enumera las claves de API y los tokens de SCIM cuyo hash aún no se ha vuelto a calcular:

```bash
kubectl logs job/<release>-rotate-encryption-secret-<revision> -n <namespace>
```

Cuando falla, vuelve a actualizar para ejecutarlo de nuevo: continúa donde lo dejó.

### Quitar la clave antigua de la release

Cuando el registro del Job, o una ejecución posterior, ya no enumere ninguna clave de API ni ningún token de SCIM pendiente de volver a calcular su hash, vuelve a poner `runJob` en `false`, vacía `encryptionSecretRotation.previousSecret` y actualiza. Hasta que la rotación haya terminado, los pods no arrancan sin la clave antigua.
:::
:::

## Los demás secretos

Ninguno de estos cifra lo que guarda OneUptime, así que cada uno se puede cambiar solo con el ajuste, al coste indicado.

Mientras `ONEUPTIME_SECRET` o `REGISTER_PROBE_KEY` no estén definidos o sigan teniendo un valor que distribuye el repositorio de OneUptime, o una contraseña de un almacén de datos siga teniéndolo, la página **Estado de OneUptime** del Admin Dashboard lo indica, nombrando el ajuste y nunca su valor.

### ONEUPTIME_SECRET

La clave del clúster que los propios servicios de OneUptime se presentan entre sí. En Docker Compose, define un valor nuevo en `config.env` y ejecuta `npm start`, que vuelve a crear todos los contenedores con él. En Kubernetes, define `oneuptimeSecret` (o `externalSecrets.oneuptimeSecret`) y actualiza: hasta que todos los pods ejecuten la nueva release, se rechazan las llamadas entre un pod antiguo y uno nuevo.

### REGISTER_PROBE_KEY

Lo que presenta una sonda para registrarse como sonda global. Las sondas ya registradas siguen funcionando. Una sonda que ejecutas fuera de la instalación se registra con el valor nuevo a partir de entonces: defínelo también allí. En Docker Compose, defínelo en `config.env` y ejecuta `npm start`; en Kubernetes, define `registerProbeKey` (o `externalSecrets.registerProbeKey`) y actualiza.

### Claves de sondas y de Runners

Las sondas globales y el Runner incluidos presentan `GLOBAL_PROBE_1_KEY`, `GLOBAL_PROBE_2_KEY` y `GLOBAL_RUNNER_KEY`, y vuelven a registrarse con ellas en cada arranque: define un valor nuevo en `config.env` y ejecuta `npm start`, sin interrupción de la supervisión. Una sonda o un Runner añadido a un proyecto tiene una clave que creó OneUptime: el botón **Restablecer clave de sonda** de la página de la sonda, o el botón **Restablecer clave del Runner** de la página del Runner, crea una nueva, que después le das a la sonda o al Runner. Rotar `ENCRYPTION_SECRET` mantiene todas estas claves en funcionamiento.

### Contraseñas de los almacenes de datos

`DATABASE_PASSWORD` es la de PostgreSQL, y PostgreSQL solo la toma cuando crea su base de datos: cambia primero la contraseña en PostgreSQL (`ALTER USER`), después define el mismo valor en `config.env` y ejecuta `npm start`. El ClickHouse y el Valkey que ejecuta Docker Compose toman `CLICKHOUSE_PASSWORD` y `VALKEY_PASSWORD` en cada arranque, así que basta con un valor nuevo en `config.env` y `npm start`, y ClickHouse conserva sus datos. Un almacén de datos que OneUptime no ejecuta toma una contraseña nueva primero donde se gestiona, y después en los ajustes de OneUptime o en tus valores de Helm.

### Claves VAPID

`VAPID_PUBLIC_KEY` y `VAPID_PRIVATE_KEY` (los valores `vapid` del chart) firman las notificaciones push del navegador. Un par nuevo detiene todos los navegadores suscritos con el antiguo: los usuarios vuelven a activar las notificaciones del navegador. Define ambos a la vez y después ejecuta `npm start` o actualiza.

### Clave de cuenta de Let's Encrypt

`LETS_ENCRYPT_ACCOUNT_KEY` (`letsEncrypt.accountKey` del chart, o `letsEncrypt.existingSecret`) es la cuenta con la que OneUptime pide los certificados de los dominios personalizados. Si se deja vacía, OneUptime crea una y la guarda cifrada con `ENCRYPTION_SECRET`. Una clave nueva es una cuenta nueva: los certificados ya emitidos siguen funcionando, y las renovaciones se piden con la cuenta nueva.
