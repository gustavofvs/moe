# O app monitora checks e notifica a sessão uma vez

Status: accepted
Date: 2026-12-01
Card: #100

## Context

O agente desperdiça turnos e contexto consultando CI periodicamente. O plugin SCM já atualiza a interface, mas acompanha o foco e não guarda uma espera vinculada a uma sessão estável.

## Decision

Adicionar watch_pr ao MCP nativo. O agente registra owner/repo e PR e encerra o turno. O app persiste a espera no SQLite, consulta gh em background com intervalo e timeout limitados e entrega uma única nota à sessão ao concluir, fechar o PR ou falhar. Esperas são consultáveis/canceláveis, limitadas por quantidade e duração; nenhuma consulta acorda o agente antes de um resultado terminal. O monitor não integra nem modifica o GitHub.

## Options considered

Estender SCM: exige nova ponte de registro/identidade e mudança da API de plugins. Watcher genérico de comandos: concede execução arbitrária sem necessidade. Repetir consultas pelo agente: mantém o desperdício que motivou a mudança.

## Consequences

Esperas sobrevivem ao restart e à migração via chave estável da sessão. Requer gh instalado e autenticado. O app precisa estar aberto para consultar. O agente confere o SHA final antes de executar qualquer merge autorizado.
