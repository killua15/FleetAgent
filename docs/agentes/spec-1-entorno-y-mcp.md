# Spec 1 · Entorno bloqueado y MCP de Hangar

Estado: **propuesta, sin aprobar** · 22-12-2026 · depende de la spec 0 · plan completo en `agentes-plan.html`

Todo es genérico: cualquier gestor de tareas (hoy ClickUp y GitHub Issues), cualquier forja (GitLab y GitHub) y cualquier fuente de documentación conectada a Hangar.

## Problema

Un agente de la spec 0 puede hacer todo lo que puede su cuenta: `git push` a cualquier rama, `glab`/`gh` (incluido fusionar) y los conectores de la cuenta (ClickUp, GitLab, Outline…), también para escribir. Pedirle en el prompt que no lo haga no basta. Se comprobó con el CLI real en la prueba de Cadenas: una regla que deniega `git push` deja pasar `git -C . push`.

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
