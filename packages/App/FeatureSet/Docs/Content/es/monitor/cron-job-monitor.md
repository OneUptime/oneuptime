# Monitor de tareas cron

Un monitor de tarea cron vigila una tarea programada. Usted indica a OneUptime cuándo debe ejecutarse la tarea, y la tarea informa cada ejecución a las URL del monitor. OneUptime abre un incidente cuando una ejecución se omite, falla o tarda demasiado, y lo resuelve cuando la siguiente ejecución sale bien.

Se apoya en el [Monitor de solicitudes entrantes](/docs/monitor/incoming-request-monitor): usa la misma clave secreta y la misma URL `/heartbeat`, y añade un calendario, duraciones de ejecución y detección de fallos.

## Crear un monitor de tarea cron

Vaya a **Monitores** y haga clic en **Crear monitor**. En **Tipo de monitor**, elija **Tarea cron**, escriba un **Nombre** y defina la **Programación**: una expresión cron de cinco campos, como `0 2 * * *` para todos los días a las 02:00. La página del monitor muestra las URL a las que llamar.

En **Más campos** también puede definir:

- **Zona horaria**: La zona horaria en la que se lee el calendario. Por defecto, UTC.
- **Periodo de gracia (minutos)**: Cuánto tiempo después de la hora programada puede informar una ejecución antes de contarse como omitida.
- **Duración máxima (minutos)**: Cuánto puede durar una ejecución, desde el ping de inicio hasta el final. Déjelo vacío para no limitar.

## Las URL de ping

Su monitor tiene tres URL, construidas a partir de su clave secreta:

```text
https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/start
https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/success
https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/fail
```

Sustituya `https://oneuptime.com` por la URL de su instancia de OneUptime si la aloja usted mismo. Envíe solicitudes **GET** o **POST**.

- **start** marca el comienzo de una ejecución. Es opcional, pero sin él OneUptime no puede saber cuánto duró una ejecución.
- **success** marca una ejecución que terminó bien. Una solicitud simple a `/heartbeat/YOUR_SECRET_KEY` significa lo mismo.
- **fail** marca una ejecución que terminó mal.

Añada `?exitCode=N` a cualquiera de ellas para informar del código de salida de la tarea. Un código de salida distinto de cero cuenta como fallo, sea cual sea la URL llamada. Lo que envíe como cuerpo se guarda como registro de la ejecución y aparece en los registros del monitor.

Si una nueva ejecución comienza mientras otra sigue en curso, prevalece el último inicio. Un ping de éxito sin ping de inicio cuenta como una ejecución de duración desconocida.

## Informar de una ejecución

Envuelva su tarea para que informe antes y después:

```bash
curl -fsS https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/start
/usr/local/bin/backup.sh
curl -fsS "https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/success?exitCode=$?"
```

Para enviar el final de la salida de la tarea junto con el resultado:

```bash
output=$(/usr/local/bin/backup.sh 2>&1); code=$?
echo "$output" | tail -c 10000 | curl -fsS --data-binary @- \
  "https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/success?exitCode=$code"
```

## Qué cuenta como fallo

- **Ejecución omitida**: una hora programada pasó en más del periodo de gracia y la tarea no ha informado desde entonces. Las horas anteriores a la creación del monitor nunca cuentan. Mientras una ejecución sigue en curso y hay una duración máxima configurada, ninguna ejecución cuenta como omitida: una ejecución que se queda colgada se informa como demasiado larga.
- **Ejecución fallida**: la última ejecución terminó con un ping de fallo o un código de salida distinto de cero.
- **Ejecución demasiado larga**: la ejecución en curso, o la última, superó la duración máxima.

El monitor comprueba el calendario cada minuto, así que una ejecución omitida o demasiado larga se detecta en aproximadamente un minuto.

## Criterios

Un nuevo monitor de tarea cron empieza con dos criterios. El monitor pasa a **Sin conexión** y se abre un incidente cuando cualquiera de estas comprobaciones es verdadera: **Ejecución de la tarea cron omitida**, **Ejecución de la tarea cron fallida**, **Ejecución de la tarea cron demasiado larga**. Vuelve a **En línea** y el incidente se resuelve solo cuando las tres son falsas.

Puede editar estos criterios como cualquier otro: por ejemplo, quite **Ejecución de la tarea cron demasiado larga** para ignorar las ejecuciones lentas, o añada un filtro **Expresión de JavaScript** sobre el registro que envía su tarea.

> [!NOTE]
> La clave secreta de la URL es la credencial. Quien la conozca puede informar de ejecuciones del monitor, así que trátela como un secreto. Para sustituirla, use **Restablecer clave secreta de solicitud entrante** en la página **Ajustes** del monitor y luego actualice la tarea.
