# Moe — Português (Brasil)

composer-placeholder = Descreva uma tarefa ou faça uma pergunta
pick-folder = Escolha a pasta do projeto
attach = Anexar imagens (⇧⌘A)
connect-hint = Se o agente pedir login, rode ele uma vez no terminal (claude, codex ou agy) e tente de novo.
lang-tip = Idioma (⇧⌘L)
untitled = Nova sessão
new-session = Nova sessão
sessions = Sessões
hero-title = O que vamos produzir hoje?
sug-build = Arrumar o build e mostrar passando
sug-review = Revisar minhas mudanças não commitadas
sug-audit = Auditar o repo atrás de bugs e código morto
sug-feature = Planejar e construir a próxima feature
connecting = Iniciando { $name }…
working = Trabalhando… { $secs }
worked-for = Trabalhou por { $secs }
steps = { $done }/{ $total } etapas
tool-failed = Falhou
tool-input = Entrada
tool-expand = Ampliar
tool-output = Saída
tool-no-output = Sem saída
tool-waiting = Aguardando o resultado
# An MCP tool row, as Claude says it; label is "server: tool".
mcp-used = Usou { $label }
mcp-using = Usando { $label }
mcp-use-failed = Falha ao usar { $label }
plan = Plano
ask-next = Próximo
ask-submit = Enviar
ask-skip = Pular
ask-other = Outro
ask-other-placeholder = Digite sua própria resposta aqui
ask-of = { $position } de { $count }
ask-prev-q = Mostrar pergunta anterior
ask-next-q = Mostrar próxima pergunta
ask-skipped = Ignorado
ask-dismiss = Dispensar pergunta
band-more = Mais opções
u-send = Enviar
queue-send = Enviar ao turno atual · ⌘↵ para enfileirar
queue-count = { $n ->
    [one] Uma mensagem pendente
   *[other] { $n } mensagens pendentes
    }
queue-steering = Aguardando a próxima etapa
queue-deferred = Aguardando o fim do turno
queue-images = { $n ->
    [one] [Imagem]
   *[other] [{ $n } imagens]
    }
queue-actions = Ações da mensagem pendente
queue-edit = Editar no campo de mensagem
queue-now = Enviar agora
queue-remove = Remover da fila
queue-expand = Expandir mensagens pendentes
queue-collapse = Recolher mensagens pendentes
queue-change-failed = Não foi possível alterar a mensagem. Ela pode já estar a caminho.
queue-take-back-failed = Não foi possível retirar a mensagem. Pressione Parar ou Esc novamente para interromper o turno.
chat-latest = Ir para o fim da conversa
ask-unanswered = A pergunta { $n } não foi respondida
ask-choose = Escolha uma opção ou pule esta pergunta
permission = Permissão
orch-send = Enviar
orch-done = Orquestrador: verificado, pronto.
orch-fix = Orquestrador: corrigir agora — { $what }
orch-verify = Orquestrador: arquivos mudaram sem checagem — verificando antes de dar por pronto.
orch-next = Orquestrador: próxima etapa ({ $done }/{ $total }) — { $step }
orch-resume = Orquestrador: cortado no meio — retomando.
orch-loop = Orquestrador: parou — "{ $what }" falhou { $n } vezes. Precisa de você.
orch-limit = Orquestrador: limite de rodadas. Envie a sugestão pra continuar.
orch-cancelled = Orquestrador: você parou este turno.
orch-refused = Orquestrador: o agente recusou. Reformule ou troque de agente.
lvl-off = Sem orquestrador
lvl-lite = Sugere o próximo passo; você envia
lvl-full = Envia os próximos passos sozinho (até 6 rodadas)
lvl-ultra = Até 20 rodadas e aprova pedidos "permitir uma vez"
st-tokens = tokens
st-turns = { $n ->
    [one] 1 turno
   *[other] { $n } turnos
}
st-context = contexto
m-new = Nova Sessão
m-open-folder = Abrir Pasta…
m-attach = Anexar Imagens…
m-stop = Parar
m-copy-last = Copiar Última Resposta
m-quit = Sair do Moe
m-hide = Ocultar Moe
m-hide-others = Ocultar Outros
m-show-all = Mostrar Tudo
m-file = Arquivo
m-edit = Editar
m-view = Visualizar
m-undo = Desfazer
m-redo = Refazer
m-cut = Recortar
m-copy = Copiar
m-paste = Colar
m-select-all = Selecionar Tudo
m-lang = Trocar Idioma
m-focus = Focar no Campo
projects = Projetos
add-project = Adicionar pasta de projeto
lvl-name-off = Orquestrador off
lvl-name-lite = Sugere
lvl-name-full = Auto
lvl-name-ultra = Ultra
settings = Configurações
overview = Visão geral
env = Ambiente
this-computer = Este computador
review = Revisão
subagents = Subagentes · { $n }
subagents-more = Mais · { $n }
subagents-less = Menos
subagent-steps = Passos · { $n }
agents-more = Mais · { $n } { $n ->
    [one] agente
   *[other] agentes
}
agents-less = Menos agentes
thinking = Pensando…
hero-sub-in = Em { $name }. Escolha o agente e o modelo abaixo e descreva o resultado; o orquestrador cuida dos próximos passos.
wt-hidden = Ocultando { $n } worktrees descobertas
wt-showing = { $n } worktrees descobertas
pick-agent = Agente
pick-model = Modelo
pick-effort = Esforço
boot = Iniciando…
boot-plugin = Carregando o plugin { $name }…
set-general = Geral
set-about = Sobre
set-language = Idioma
set-orchestrator = Orquestrador
set-thinking = Mostrar o pensamento expandido
set-thinking-hint = O pensamento sempre aparece aberto enquanto chega; isto mantém aberto depois do turno também.
set-notifications = Notificações
set-notifications-hint = Uma notificação do macOS e um selo no Dock quando um turno termina, um card precisa de você ou um agente pergunta algo, a menos que você esteja olhando.
set-plugins = Plugins
set-plugins-hint = Plugins WebAssembly em sandbox. Cada um só faz o que as permissões dele deixam. Ligar ou desligar recarrega os plugins.
set-builtin = embutido
set-plugin-error = Falhou ao carregar
set-permissions = permissões:
set-open-plugins = Abrir pasta de plugins
set-new-plugin = Novo plugin: npx moe-plugin new <nome> (plugins/sdk)
set-agents = Agentes
set-agents-hint = Claude Code e Codex rodam pelos adaptadores ACP do próprio Moe; o Antigravity fala ACP sozinho.
m-settings = Configurações…
thought = Pensou
sidebar = Barra lateral
context-title = Contexto
worked-steps = Trabalhou por { $secs } · { $n ->
    [one] 1 etapa
   *[other] { $n } etapas
}
effort-low = Baixo
effort-medium = Médio
effort-high = Alto
effort-xhigh = Extra alto
effort-max = Máximo
effort-minimal = Mínimo
effort-none = Nenhum
set-thinking-display = Pensamento do Claude Code
set-thinking-display-hint = Quanto do pensamento o Claude envia. Vale para novas sessões.
thinking-summarized = Resumido
thinking-highlights = Destaques
thinking-omitted = Oculto
steps-n = { $n ->
    [one] 1 etapa
   *[other] { $n } etapas
}
m-open-in = Abrir em
m-rename = Mudar o nome
m-fork = Bifurcar
m-share = Copiar como Markdown
m-keep-awake = Manter computador ativo
m-keep-awake-hint = Enquanto o Moe estiver aberto
m-archive = Arquivar
m-delete = Apagar
view-normal = Normal
view-thinking = Pensamento
view-verbose = Detalhada
finder = Finder
terminal = Terminal
connectors = Conectores
connectors-n = { $n } servidores
changes = Alterações
files-n = { $n } arquivos
commit-changes = Fazer commit das alterações
archived = Arquivadas
archived-n = Arquivadas · { $n }
art-markdown = Documento
art-chart = Gráfico
art-svg = Diagrama
art-diff = Diff
art-code = Código
art-html = HTML
art-mermaid = Mermaid
art-bad-chart = Não deu pra ler o JSON deste gráfico.
art-open-browser = Abrir no navegador
act-copy-content = Copiar
artifacts-n = Artefatos · { $n }
sum-ran = { $n ->
    [one] executou { $n } comando
   *[other] executou { $n } comandos
}
sum-read = { $n ->
    [one] leu { $n } arquivo
   *[other] leu { $n } arquivos
}
sum-edited = { $n ->
    [one] editou { $n } arquivo
   *[other] editou { $n } arquivos
}
sum-searched = pesquisou no código
sum-fetched = { $n ->
    [one] buscou { $n } página
   *[other] buscou { $n } páginas
}
sum-agents = { $n ->
    [one] executou { $n } subagente
   *[other] executou { $n } subagentes
}
sum-used = { $n ->
    [one] usou { $name }
   *[other] usou { $name } { $n } vezes
}
sum-other = { $n ->
    [one] usou { $n } ferramenta
   *[other] usou { $n } ferramentas
}
sum-more = { $n ->
    [one] e mais { $n } ação
   *[other] e mais { $n } ações
}
sum-failed = { $meta } ({ $n } com falha)
perm-default = Manual
perm-acceptEdits = Aceitar edições
perm-plan = Planejamento
perm-auto = Automático
perm-bypassPermissions = Ignorar permissões
ago = Há { $t }
u-fork = Bifurcar a partir daqui
u-retry = Tentar de novo
u-edit = Editar
u-copy = Copiar
verb-read = Leu
verb-read-live = Lendo
verb-read-failed = Falha ao ler
verb-edited = Editou
verb-edited-live = Editando
verb-edited-failed = Falha ao editar
verb-ran = Executou
verb-ran-live = Executando
verb-ran-failed = Falha ao executar
verb-agent = Executou subagente
verb-agent-live = Executando subagente
verb-agent-failed = Falha ao executar o subagente
m-go = Ir
m-back = Voltar
m-forward = Avançar
m-window = Janela
m-minimize = Minimizar
m-zoom = Zoom
m-help = Ajuda
m-logs = Abrir Logs
m-plugins-dir = Abrir Pasta de Plugins
compacting = Compactando sessão…
compacting-idle = Compactando sessão ociosa…
compacted = Sessão compactada
compacted-from = Sessão compactada · de { $tokens } tokens
compacted-saved = Sessão compactada · economizou { $tokens } tokens
compacted-idle = Compactada enquanto ociosa
compacted-idle-from = Compactada enquanto ociosa · de { $tokens } tokens
compacted-idle-saved = Compactada enquanto ociosa · economizou { $tokens } tokens
idle-compact-label = Compactação ociosa
idle-compact-in = em { $t }
idle-compact-soon = em instantes
idle-compact-running = compactando…
idle-compact-at = a partir de { $tokens }
idle-compact-near-limit = pausada (limite)
idle-compact-done = concluída
idle-compact-off = desativada
mode = Modo
perm-auto-d = O Claude gerencia decisões de permissão
perm-default-d = Sempre perguntar antes de fazer alterações
perm-acceptEdits-d = Aceitar todas as edições automaticamente
perm-plan-d = Criar um plano antes de fazer alterações
perm-bypassPermissions-d = Aceita todas as permissões
thinking-verbs = Pensando|Matutando|Cogitando|Ponderando|Contemplando|Refletindo|Cozinhando|Fuçando|Futucando|Esmiuçando|Destrinchando|Garimpando|Maquinando|Tramando|Arquitetando|Engendrando|Fermentando|Marinando|Temperando|Remexendo|Rebolando|Sambando|Gingando|Batucando|Rabiscando|Desenrolando|Desembaraçando|Fuxicando|Bisbilhotando|Xeretando|Caraminholando|Elucubrando|Divagando|Devaneando|Filosofando|Bolando|Inventando|Destilando|Lapidando|Burilando|Garatujando|Perambulando|Zanzando|Ziguezagueando|Fervilhando|Borbulhando|Chocando|Encafifando|Peneirando|Costurando|Tricotando|Bordando|Amassando|Sovando|Assando|Ruminando|Conjurando|Alquimiando|Mandingando|Arrumando a casa|Quebrando a cuca|Puxando o fio|Juntando as peças|Fazendo arte
m-unarchive = Desarquivar
board = Quadro
board-title = Quadro · { $name }
board-wip = { $n }/{ $max } trabalhando{ $waiting ->
        [0] {""}
       *[other] {" · "}{ $waiting } esperando você
    }
board-add = Nova demanda (comece com ! se for urgente)
orch-start = Ligar orquestrador
orch-open = Abrir orquestrador
orch-session = Orquestrador · { $name }
lane-inbox = Entrada
lane-building = Fazendo
lane-validating = Verificando
lane-needs_you = Precisa de você
lane-ready = Pronto pra integrar
lane-done = Feito
badge-review = Revisão
badge-integrating = Integrando
badge-failed = Voltou pra construção
card-urgent = Urgente
card-waits-for = Espera { $deps }
card-attempt = tentativa { $n }
card-move = Mover para
card-click-open = Clique para abrir
m-board = Quadro do Projeto
m-restart = Reiniciar o Moe
sys-orchestrator = Instruções do orquestrador
sys-worker = Briefing do card
board-ask = Peça ao orquestrador (comece com ! se for urgente)
board-empty = Nada no quadro ainda
board-empty-hint = Converse com o orquestrador (Orquestrador, logo abaixo do projeto). Ele decide os cards, divide o trabalho e põe workers em worktrees próprias; o que precisar de você aparece em "Precisa de você".
orch-off = Orquestrador desligado
orch-off-hint = liga sozinho quando você pedir algo
orch-starting = Ligando o orquestrador…
orch-working = Orquestrador trabalhando
orch-idle = Orquestrador esperando
orch-error = Erro no orquestrador
lane-empty-inbox = O orquestrador põe aqui o que decidir fazer.
lane-empty-building = Workers trabalhando aparecem aqui.
lane-empty-validating = O Moe roda os testes do projeto aqui.
lane-empty-needs_you = Nada esperando por você.
lane-empty-ready = Prontos pra integrar, um de cada vez.
lane-empty-done = Integrados e verificados.
worker-starting = iniciando
worker-working = trabalhando
worker-working-for = trabalhando há { $m } min
worker-idle = parado
proj-branch = Trocar de branch
proj-remove = Remover da lista
branch-switched = Agora em { $branch }
orchestrator = Orquestrador
orch-wip = Workers ao mesmo tempo
orch-stop = Desligar orquestrador
proj-edit = Editar projeto
proj-edit-menu = Editar projeto…
proj-name = Nome
proj-icon = Ícone
proj-icon-pick = Escolher ícone…
proj-icon-auto = Usar o detectado
proj-save = Salvar
proj-cancel = Cancelar
cmd-clear = Começar de novo: limpa a conversa e encerra o agente
orch-empty-sub = Diga o que você quer neste projeto. Ele faz a triagem (o que é urgente vem primeiro), registra as decisões em ADRs, cria os cards e põe workers pra trabalhar em worktrees próprias.
orch-sug-state = Me mostra o estado do projeto
orch-sug-fix = Tem algo quebrado? Verifica e conserta
orch-sug-plan = Vamos planejar a próxima feature
orch-sug-review = Revise o que está pendente no quadro
orch-base = Branch base
tip-detail = Visualização detalhada (mostra todas as etapas)
connectors-attention = { $n } para reconectar
mcp-needs-auth = precisa login
mcp-failed = falhou
mcp-disabled = desligado
mcp-pending = iniciando
show-more = Mostrar mais
show-less = Mostrar menos
ctx-used = { $pct }% usado
ctx-after-turn = O detalhamento aparece depois do primeiro turno.
ctx-messages = Mensagens
ctx-mcp-tools = Ferramentas MCP
ctx-system-tools = Ferramentas do sistema
ctx-skills = Skills
ctx-system-prompt = Instruções do sistema
ctx-mcp-server-instructions = Instruções dos servidores MCP
ctx-memory-files = Arquivos de memória
ctx-custom-agents = Agentes personalizados
ctx-autocompact-buffer = Buffer de compactação automática
ctx-free-space = Espaço livre
ctx-mcp-tools--deferred = Ferramentas MCP (carregamento adiado)
ctx-system-tools--deferred = Ferramentas do sistema (carregamento adiado)
panel-terminal = Terminal
panel-browser = Navegador
panel-side = Conversa paralela
side-empty = Uma conversa ao lado da principal: pergunte sobre ela, explore, sem mexer no que a principal está fazendo.
side-placeholder = Pergunte algo sem interromper a conversa principal
panel-tasks = Tarefas em segundo plano
panel-pick = Painéis
session-menu = Opções da sessão
panel-artifact = Artefatos
panel-plugin = Plugin
panel-plugins-section = Plugins
panel-plugin-empty = Nenhuma visualização de plugin disponível.
panel-plugin-loading = Carregando plugin…
panel-plugin-updating = Atualizando…
panel-dock-split = Dividir lado a lado
panel-dock-tabs = Abas
search-sidebar-ph = Buscar conversas…
search-chat-ph = Buscar na conversa…
search-no-results = Nenhuma conversa encontrada
u-rewind = Voltar até aqui
rewind-title = Voltar até esta mensagem
rewind-body-files = Restaurar arquivos cria antes um backup de segurança (refs/moe/checkpoints/) e nunca apaga arquivos ignorados ou altera o histórico do branch.
rewind-body-chat = Não há checkpoint de arquivos para esta mensagem. Você ainda pode voltar só a conversa até este ponto.
rewind-both = Voltar conversa e arquivos
rewind-chat-only = Só conversa
rewind-cancel = Cancelar
panel-add = Adicionar painel
panel-close = Fechar painel
panel-show = Mostrar painéis
panel-hide = Ocultar painéis
art-switch = Trocar artefato
art-versions = Versões do artefato
panes = Painéis
activity-panel = Painel de atividades
changes-none = Nenhuma alteração em relação ao último commit.
changes-comment = Comentar esta linha
changes-comment-placeholder = Comentário para o agente
changes-comment-save = Salvar
changes-comment-cancel = Cancelar
changes-comment-remove = Remover
changes-send-review = Enviar revisão ({ $n })
tasks-none = Nenhuma tarefa em segundo plano
tasks-running = Em execução
tasks-finished = Concluído
tasks-failed = Falhou
tasks-stopped = Parado
tasks-no-output-yet = Sem saída ainda
tasks-no-output = Nenhuma saída capturada.
term-exited = [o shell terminou: tecle algo para abrir outro]
orch-agent = Agente principal
orch-agent-next = Vale na próxima vez que o orquestrador ligar
orch-restart = Reiniciar orquestrador agora
orch-workers = Workers
orch-workers-auto = Igual ao orquestrador
role-worker = Worker
role-reviewer = Revisor
set-default-engine = Engine padrão do chat
set-default-engine-hint = Engine usada ao abrir novas conversas.
set-role-engines = Papéis e modelos
set-role-engines-hint = Engine e modelo padrão de cada papel (pode ser sobrescrito por projeto no board).
set-cli-status = CLIs instalados
set-cli-found = Instalado
set-cli-missing = Não encontrado
set-account-none = Não conectado
set-account-add = Adicionar conta
set-account-signin = Entrar
set-account-remove = Remover
set-account-default = Padrão
model-default = Escolha do orquestrador
ctx-window = Janela de contexto
ctx-send-hint = Envie uma mensagem para ver o uso de contexto.
limits-title = Limites de uso
limits-5h = Sessão (5h)
limits-7d = Semanal (7d)
limits-7d-opus = Semanal · Opus
limits-7d-sonnet = Semanal · Sonnet
limits-resets-in = renova em { $t }
err-rate-limit = Limite de uso atingido
err-connection = Erro de conexão
err-generic = Algo deu errado
sel-count = { $n ->
    [one] 1 selecionado
   *[other] { $n } selecionados
    }
sel-clear = Limpar seleção
set-copy-cmd = Copiar comando
set-perm-ui = UI
set-perm-board = Quadro
set-perm-copy = Área de transferência
set-perm-read = Leitura
set-perm-mcp = MCP
set-perm-open = Abrir
set-perm-exec = Executar

toast-more = +{ $n } mais
# Moe's own tools as cards in the conversation
mc-board_add = Card {$n} criado
mc-board_add-live = Criando card…
mc-board_move = {$n} movido
mc-board_move-live = Movendo {$n}…
mc-board_decide = Decisão em {$n}
mc-board_decide-live = Registrando decisão em {$n}…
mc-board_list = Board lido
mc-board_list-live = Lendo o board…
mc-spawn_worker = Worker iniciado em {$what}
mc-spawn_worker-live = Iniciando worker em {$what}…
mc-integrate = Integrado {$n}
mc-integrate-live = Integrando {$n}…
mc-send_message = Mensagem enviada para {$n} {$what}
mc-send_message-live = Enviando mensagem para {$n}…
mc-adr = ADR escrito
mc-adr-live = Escrevendo ADR…
mc-set_base_branch = Branch base definida: {$what}
mc-set_base_branch-live = Definindo branch base…
mc-start_session = Sessão iniciada
mc-start_session-live = Iniciando sessão…
mc-stop_session = Sessão {$n} parada
mc-stop_session-live = Parando sessão {$n}…
mc-get_session = Sessão {$n} consultada
mc-get_session-live = Consultando sessão {$n}…
mc-wrap_up = Turno encerrado
mc-wrap_up-live = Encerrando turno…
mc-update_plan = Plano atualizado · {$done}/{$total}
mc-update_plan-live = Atualizando plano…
mc-name-board_add = criar card
mc-name-board_move = mover card
mc-name-board_decide = registrar decisão
mc-name-board_list = ler board
mc-name-spawn_worker = iniciar worker
mc-name-integrate = integrar
mc-name-send_message = enviar mensagem
mc-name-adr = escrever ADR
mc-name-set_base_branch = definir branch base
mc-name-start_session = iniciar sessão
mc-name-stop_session = parar sessão
mc-name-get_session = consultar sessão
mc-name-wrap_up = encerrar turno
mc-name-update_plan = atualizar plano
mc-failed = Não deu pra {$what}
mc-moved = {$n} movido
mc-how-sent = {""}
mc-how-steered = (direcionando)
mc-how-queued = (na fila)
mc-how-interrupted = (interrompendo)


tray-header = { $n ->
    [one] 1 sessão rodando
   *[other] { $n } sessões rodando
} · { $w }/{ $l } workers
tray-idle = Nenhuma sessão rodando
tray-needs = Precisa de você: #{ $id } { $title }
tray-session-needs = Esperando você: { $title }
tray-open = Abrir o Moe
tray-quit-all = Sair do Moe e de todos os agentes…
tray-confirm-title = Sair do Moe e parar todos os agentes?
tray-confirm-body = { $n ->
    [one] 1 turno ou worker em andamento será interrompido.
   *[other] { $n } turnos ou workers em andamento serão interrompidos.
} Os cards ficam onde estão; os leases vão expirar.
tray-confirm-quit = Sair e parar os agentes
tray-confirm-cancel = Cancelar

tray-detached = { $n ->
    [one] 1 agente rodando em segundo plano
   *[other] { $n } agentes rodando em segundo plano
}
tray-quit-app = Fechar só o app (os agentes continuam)

suggest-example = Explique a arquitetura deste projeto

set-rules = Regras
set-rules-file = Arquivo
set-rules-hint = CLAUDE.md e AGENTS.md em texto puro: globais (~/.claude, ~/.codex) e por projeto.
set-rules-global = Global
set-rules-exists = · existe
set-rules-new = · ainda não existe (criado ao salvar)
set-rules-save = Salvar
set-rules-discard = Descartar
set-rules-reload = Recarregar
set-rules-overwrite = Sobrescrever
set-rules-conflict = Este arquivo mudou no disco desde que você o abriu.

perm-by-rule-allow = Permitido pela regra { $rule }
perm-by-rule-deny = Negado pela regra { $rule }
perm-always-project = Sempre neste projeto
perm-never = Nunca
set-permissions-page = Permissões
set-permissions-hint = Regras que respondem o pedido de permissão de um agente sem perguntar: permitir ou negar uma ferramenta, com um padrão opcional (Bash(git status*), Edit(src/**)). Regra do projeto vence a global; negar vence permitir.
set-permissions-global = Global
set-permissions-empty = Nenhuma regra ainda. Use "Sempre neste projeto" ou "Nunca" num pedido de permissão.
set-permissions-allow = Permitir
set-permissions-deny = Negar
set-permissions-tool = Ferramenta
set-permissions-pattern = Padrão (opcional)
set-permissions-save = Salvar
set-permissions-cancel = Cancelar
set-permissions-edit = Editar
set-permissions-remove = Remover
perm-session-always = Permitido nesta sessão

m-migrate = Migrar para…
m-migrate-orch = Só o orquestrador
m-migrate-workers = Workers ativos
m-migrate-all = Todas as sessões do projeto
migrated-divider = Migrado de { $from } pra { $to }
migrate-quota-title = Cota do { $agent } acabou
migrate-quota-body = Migrar { $n ->
    [one] 1 sessão
   *[other] { $n } sessões
} pra { $to } sem perder o contexto?
migrate-quota-btn = Migrar pra { $to }

img-dialog-title = Imagem
img-open = Abrir
img-download = Baixar

changes-commit-placeholder = Mensagem do commit…
changes-commit = Commitar
changes-commit-suggest = Sugerir
changes-push = Push
changes-open-pr = Abrir PR
changes-open-mr = Abrir MR
changes-stage-all = Marcar todos
changes-unstage-all = Desmarcar todos
changes-stage-needed = Marque pelo menos um arquivo primeiro.
changes-msg-needed = Digite uma mensagem de commit primeiro.
changes-base-warn = Você está na branch base { $branch }. Clique em Commitar de novo pra confirmar.
changes-copy-diff = Copiar
changes-select-text = Selecionar texto
changes-comment-mode = Modo comentário
changes-committed = Commit feito.
changes-pushed = Push enviado.
changes-pr-opened = PR/MR aberto no navegador.

enhance-tip = Aprimorar prompt com contexto do projeto
enhance-cancel = Cancelar aprimoramento do prompt
enhance-undo = Restaurar rascunho original
enhance-failed = Não foi possível aprimorar o prompt
enhance-clarify-title = Alinhar detalhes
enhance-other-placeholder = Digite o que preferir...
enhance-next = Próxima
enhance-generate = Gerar Prompt

set-enhance = Melhorar Prompt
set-enhance-model-group = Motor e modelo
set-enhance-model-hint = Escolha uma IA rápida e econômica para melhorar prompts, ou deixe em Automático para escolher a CLI mais rápida disponível.
set-enhance-engine = IA utilizada
set-enhance-engine-auto = Automático (mais rápida disponível)
set-enhance-engine-missing = não instalado
set-enhance-active-auto = Selecionado automaticamente: { $target }
set-enhance-model = Modelo
set-enhance-model-auto = Automático (modelo rápido)
set-enhance-instructions-group = Instruções
set-enhance-instructions-hint = As instruções pré-definidas ficam sempre ativas como base. Adicione suas próprias instruções abaixo para personalizar tom, stack preferida ou detalhes do prompt.
set-enhance-default-title = Instruções pré-definidas
set-enhance-default-badge = Sempre ativas
set-enhance-default-body = Modo Arquiteto Sênior em 2 etapas: faz triagem rápida com 3–4 perguntas clicáveis quando o rascunho for vago, depois transmite o prompt final pronto para execução no mesmo idioma, preservando menções @arquivo e contexto do projeto apenas em texto puro (zero Markdown).
set-enhance-custom-title = Suas instruções personalizadas
set-enhance-custom-placeholder = Opcional: ex. Sempre sugerir Next.js + Tailwind, priorizar acessibilidade, manter prompts objetivos em até 15 linhas…
set-enhance-save = Salvar
set-enhance-clear = Limpar personalizadas
set-enhance-saved = Salvo
