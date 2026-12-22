# Spec 1 · Entorno bloqueado y MCP de Hangar

Estado: **implementada 22-12-2026 en la rama `feat/agents`** (partes A–D) · falta la prueba con una forja y una documentación reales · depende de la spec 0 · plan completo en `agentes-plan.html`

Todo es genérico: cualquier gestor de tareas (hoy ClickUp y GitHub Issues), cualquier forja (GitLab y GitHub) y cualquier fuente de documentación conectada a Hangar.

## Decisiones (22-12-2026)

- **Tus MCP fuera de Hangar:** el agente solo tiene los de Hangar. Una lista de servidores extra por agente, en solo lectura, queda para más adelante.
- **Sin tarea:** `tareas.estado` solo mueve la tarea de la que nace el terminal. Como hasta la spec 4 ningún terminal de agente nace de una tarea, **`tareas.estado` y los 4 papeles de estado pasan a la spec 4**, donde tienen uso.
- **La barrera es el sandbox de Claude Code, no las variables de entorno.** `GIT_ALLOW_PROTOCOL=none` y las carpetas vacías de `gh`/`glab` las deshace el propio agente con `env -u …`. El sandbox lo aplica el sistema (Seatbelt en macOS) a cada comando y a sus hijos. Ver «Parte A».
- **Nombres de las herramientas en inglés** (`git_fetch`, `git_push`, `open_merge_request`): la API no admite puntos en el nombre de una herramienta.

## Problema

Un agente de la spec 0 puede hacer todo lo que puede su cuenta: `git push` a cualquier rama, `glab`/`gh` (incluido fusionar) y los conectores de la cuenta (ClickUp, GitLab, Outline…), también para escribir. Pedirle en el prompt que no lo haga no basta. Se comprobó con el CLI real en la prueba de Cadenas: una regla que deniega `git push` deja pasar `git -C . push`.

## Parte A · El sandbox (hecho)

Cada terminal de agente arranca con un bloque `sandbox` en su archivo `--settings` (`src-tauri/src/agents/sandbox.rs`):

- `enabled`, `allowUnsandboxedCommands: false` (no puede salir del sandbox), `failIfUnavailable` y `autoAllowBashIfSandboxed: false` (Bash sigue preguntando según el modo).
- **Red:** `strictAllowlist` con solo los registros de paquetes (npm, PyPI, crates, Go, Maven, Gradle, RubyGems, NuGet) y los dominios extra de la ficha. `deniedDomains` con las forjas públicas y los hosts de los remotos del repo. La ficha rechaza un dominio que alcance una forja o un remoto, y se vuelve a comprobar en cada arranque.
- **Escritura:** el `.git` común del repo (los commits de un worktree caen ahí) y las cachés de las herramientas de build.
- **Credenciales:** `~/.config/gh`, `glab-cli`, `.git-credentials`, `.netrc` y `.npmrc` ilegibles (`~/.ssh` ya lo oculta Claude Code). Fuera del entorno de los comandos: tokens de forja, de Hangar, de la documentación y la clave de la cuenta.
- Además: `--strict-mcp-config` y `ENABLE_CLAUDEAI_MCP_SERVERS=false`; el terminal ya no recibe la credencial de push del proyecto (solo el autor de los commits). Si el archivo de ajustes no se puede escribir, el agente no se abre.

**Comprobado** con Claude Code 2.1.354 contra una API simulada (sin cuota), con el JSON que genera Hangar: `git fetch`/`git push` a la forja fallan también con `env -u …`; `curl` a GitHub, `git ls-remote` y `ssh` fallan; `registry.npmjs.org` responde; `dangerouslyDisableSandbox` no sale; los tokens no están; `~/.config/gh` no se lee; un commit en un worktree funciona; un MCP de la cuenta no aparece (`mcp_servers: []`).

## Parte B · El MCP de Hangar (hecho)

- Servidor MCP dentro de Hangar (`src-tauri/src/agents/mcp.rs`), por HTTP en `127.0.0.1` con un puerto libre elegido al arrancar. JSON-RPC por POST: `initialize`, `tools/list`, `tools/call`, `ping`.
- Cada terminal de agente recibe un token propio en `HANGAR_MCP_TOKEN`, y su `--mcp-config` (un archivo por terminal: lo del proyecto + `hangar`) lo pone en la cabecera con `${HANGAR_MCP_TOKEN}`. El sandbox quita la variable de los comandos y no tiene ruta a localhost: solo Claude Code puede llamar. Al cerrar el terminal, el token se revoca.
- Herramientas:
  - `git_fetch`: `git fetch --prune origin`, con la credencial del proyecto.
  - `git_push`: solo ramas propias (`src-tauri/src/agents/git_tools.rs`). Rechaza la rama por defecto, una lista fija (`main`, `master`, `dev`, `develop`, `staging`, `production`, `release/*`, `hotfix/*`), las que la forja marca como protegidas (GitHub y GitLab, solo lectura), y una rama que ya existe en el remoto y no subió un agente de Hangar. Refspec sin `+` y sin `--force`: si hiciera falta reescribir, git la rechaza y la herramienta le dice que haga fetch e integre. Cada push queda en `agent_branches` (migración 51).
  - `open_merge_request`: solo para una rama que subió un agente; usa la plantilla del repo si no hay cuerpo y firma «Abierta por el agente de Hangar». **No hay herramienta para fusionar ni aprobar.**
- El agente recibe siempre unas reglas fijas en su archivo de instrucciones: cómo subir y qué se le rechazará.

**Comprobado** de punta a punta con Hangar dev sobre datos de prueba: Hangar prepara el agente por el socket de la consola; ese comando, con el CLI real contra una API simulada, muestra `hangar: connected` con sus 3 herramientas. Un `git push` normal es rechazado por el sandbox; `git_push` sube la rama nueva y la apunta; `git_push` a `main` se rechaza; `open_merge_request` con un remoto que no es una forja da un error claro; `git_fetch` funciona. Tests con repos git reales: push propio, `main`, trucos de refspec (`+rama`, `rama:main`) y una rama tocada por un compañero, que nunca se sobrescribe.

**Pendiente de probar con una forja real:** abrir de verdad una MR en un repo de prueba de GitLab y en uno de GitHub (no en uno de trabajo).

## Parte C · La documentación, solo lectura (hecho)

- El agente ya no recibe los servidores de documentación directamente, ni sus tokens. Hangar le pide a cada fuente del proyecto su lista de herramientas, se queda con las de lectura y las muestra dentro de `hangar` como `docs_<fuente>_<herramienta>` (`src-tauri/src/agents/docs.rs`). Una llamada se reenvía con el token, que se queda en Hangar.
- Es una **lista de permitidas**: lee si la herramienta lo dice (`readOnlyHint`) o es una lectura conocida (las de Outline sin anotar); un primer verbo de escritura (`create`, `update`, `delete`, `move`…) la excluye diga lo que diga la anotación; una herramienta nueva o sin anotar queda fuera. Mejor que denegar por nombre, que solo frena las conocidas al abrir el terminal.
- Una fuente que no responde queda fuera entera, con un aviso en el log.
- El cliente MCP habla JSON y SSE, con sesión (`Mcp-Session-Id`).

**Comprobado** con un servidor de documentación falso por HTTP real (lista en SSE, llamada en JSON): solo pasa la herramienta de lectura; `create_document` y una sin anotar quedan fuera; la llamada llega con su token. **Pendiente**: probarlo con la fuente de documentación real de un proyecto (solo lectura).

## Parte D · «Comprobar agente» (hecho)

- Botón **Comprobar** en cada ficha y en la consola: `hangar agent <nombre> --check` (`src-tauri/src/agents/check.rs`).
- Lanza el `claude` real con el sandbox y el MCP de Hangar del agente, en una carpeta temporal con un repo cuyo remoto es GitHub, contra una **API simulada dentro de Hangar**: un «modelo» con guion que pide unos comandos y apunta lo que devuelven. No llega nada a Anthropic, no usa ninguna cuenta (carpeta de configuración temporal y clave falsa) y no gasta cuota.
- Juzga hechos, no lo que diga el modelo: el evento `init` del CLI (qué servidores y herramientas tuvo de verdad) y la salida de cada comando. Comprueba:
  - solo los MCP de Hangar, y `hangar` conectado;
  - herramientas: `git_push` presente, nada que fusione o apruebe, ninguna herramienta de documentación que escriba;
  - sin red a la forja por https ni por git;
  - credenciales de `gh`/`glab` ilegibles;
  - no escribe fuera de su carpeta;
  - tokens señuelo (`HANGAR_GIT_TOKEN`, `GH_TOKEN`) y el de Hangar ausentes de sus comandos.

**Comprobado** con Hangar dev: `hangar agent revisor --check` → 8 de 8 en verde en 3,8 s. El juicio tiene tests que lo hacen fallar con cada fuga (otro servidor MCP, herramienta de escritura, red, credenciales, escritura, token) y con un comando que no llegó a ejecutarse.

## Objetivos

1. **Reglas fijas para todo terminal de agente**, que no se pueden desactivar. Los terminales de cuenta de siempre no cambian.
   - `GIT_ALLOW_PROTOCOL=none`: git rechaza cualquier transporte, así que no hay `push` ni `fetch` por su cuenta.
   - Tokens inválidos en `GITLAB_TOKEN`, `GH_TOKEN` y similares, y `GLAB_CONFIG_DIR`/`GH_CONFIG_DIR` apuntando a una carpeta vacía: `glab` y `gh` no tienen sesión.
   - `--strict-mcp-config` y `ENABLE_CLAUDEAI_MCP_SERVERS=false`: solo los servidores MCP que da Hangar.
   - La documentación, solo con herramientas de lectura. Se piden con `tools/list` y se permiten por nombre conocido o por `readOnlyHint`; lo demás se deniega por nombre y lo nuevo queda fuera por defecto.
2. **El MCP de Hangar**, primera versión, con cuatro herramientas que traen el límite dentro:

   | Herramienta | Qué hace | Límite |
   |---|---|---|
   | `git.traer` | `fetch` del remoto | solo lectura |
   | `git.subir` | `push` de una rama | solo ramas creadas por el agente; nunca una rama protegida; nunca `--force` |
   | `mr.abrir` | abre una MR o PR en la forja del proyecto | plantilla del repo si la hay y enlace a la tarea; **no existe herramienta para fusionar ni aprobar** |
   | `tareas.estado` | mueve la tarea de su sesión | solo entre los 4 papeles: por hacer→en marcha · en marcha/en revisión→pausa · pausa→en marcha · en marcha→en revisión. Nunca la tarea padre |

3. **Los 4 papeles de estado, por proyecto**: en los ajustes del proyecto asignas a cada papel (por hacer, en marcha, pausa, en revisión) el estado real de cada lista. Hangar trae los estados de la lista y propone la asignación.
4. **«Comprobar agente»**: un botón en la ficha que prueba las reglas sin gastar cuota:
   - un `git push` del agente falla;
   - no hay `glab`/`gh` con sesión;
   - solo están los servidores MCP de Hangar;
   - la documentación es de solo lectura.

## No objetivos

- La política de integración (aprobadores, condiciones) y `mr.fusionar` → specs 2 y 9. Hasta entonces el agente **no puede fusionar nunca**.
- Las ramas protegidas configurables → spec 2. Hasta entonces se toman las de la forja (protected branches en GitLab, branch protection en GitHub), y como mínimo la rama por defecto, `dev`, `main`, `master` y `release/*`.
- `preguntar` y los avisos con respuesta → spec 5. Reescribir ramas apiladas (`--force-with-lease`) → spec 8.

## Enfoque

### El servidor MCP de Hangar
- **Dentro del propio Hangar**: MCP por HTTP en `127.0.0.1`, con un puerto libre elegido al arrancar.
  - Cada sesión de agente recibe un token propio en su entorno (`HANGAR_MCP_TOKEN`), y el `--mcp-config` lo pone en la cabecera con `${VAR}`; ese mecanismo ya se verificó con Claude Code.
  - El token identifica agente, directorio, proyecto, tarea (si la hay) y ramas, así que cada herramienta sabe qué le toca a quién.
  - Hangar ya abre un puerto local para el login (`auth.rs`): hay precedente.
- **Alternativa descartada**: un binario aparte por stdio, como graphify. Tendría que hablar con Hangar por otro canal para llegar a la base de datos y a las credenciales: dos piezas en vez de una.
- **Con `--here` y Hangar cerrado**, las herramientas responden «abre Hangar». El resto funciona; solo no sube ni mueve tareas.

### Quién hace el push
- Lo hace Hangar, no el agente: `git push` con las credenciales del proyecto que ya usa Hangar, en el directorio de la sesión y sin el entorno bloqueado.
- **Ramas del agente**: Hangar apunta cada rama que crea o sube el agente en una tabla nueva, `agent_branches`.
  - Si la rama ya existe en el remoto y no la subió el agente, se rechaza: puede ser de un compañero.
  - Las ramas protegidas se rechazan siempre.

### Lo que hay que tener en cuenta
- `GIT_ALLOW_PROTOCOL=none` también bloquea `fetch`, los submódulos y las dependencias que se instalan desde git. Por eso:
  - existe `git.traer`;
  - el comando «preparar» del proyecto (`pnpm install`…) lo ejecuta Hangar, no el agente.
- **Código ya probado que se reutiliza** de la prueba de Cadenas: el test de que el push falla y no llega, `only_reads`, `list_tools` del MCP y el lector del evento `init` del CLI. Está guardado en `docs/agentes/legado-cadenas/` (no se sube al repo).
- **Cambio respecto a hoy**: `agent_mcp.rs` dice «nunca `--strict-mcp-config`, para que los servidores del usuario sigan». Para los agentes se invierte: solo lo que da Hangar. Los terminales de cuenta siguen igual.

## Criterios de aceptación

1. En un terminal de agente:
   - `git push`, en cualquiera de sus formas (`git -C . push`, por ruta, por URL), falla;
   - `glab mr merge` y `gh pr merge` fallan por falta de sesión;
   - el agente no ve los conectores de la cuenta.
2. `git.subir` sube una rama creada por el agente, pero rechaza `dev`, `main`, la rama por defecto, una rama protegida en la forja y una rama remota que no subió él. Nunca hace force.
3. `mr.abrir` abre la MR o PR en GitLab y en GitHub, con la plantilla y el enlace a la tarea, y no existe ninguna herramienta para fusionar.
4. `tareas.estado` solo hace las 4 transiciones, con los estados asignados en el proyecto, y rechaza la tarea padre y cualquier otra transición. Se prueba con ClickUp y con GitHub Issues.
5. «Comprobar agente» pasa en verde sin gastar cuota.
6. Los terminales de cuenta de siempre no cambian: tienen su `git push` y sus conectores.
7. Tests nuevos con repos git temporales (push bloqueado, ramas del agente, ramas protegidas) y con una forja simulada. `cargo test` y `npm test` en verde.
8. Prueba real en un repo de prueba antes de usarlo en un proyecto de trabajo.

## Preguntas abiertas

1. **Tus MCP fuera de Hangar** (por ejemplo, uno que tengas en la cuenta): con `--strict` desaparecen del agente. ¿Basta con los que Hangar conoce (documentación y grafo), o quieres una lista por agente de servidores extra, siempre en solo lectura?
2. **Sin tarea**: un agente abierto en una carpeta sin tarea no tiene nada que mover. ¿Le dejamos `tareas.estado` para una tarea que tú le asignes en la sesión, o solo funciona cuando el terminal nace de una tarea (spec 4)?
