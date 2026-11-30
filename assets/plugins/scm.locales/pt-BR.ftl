refresh = Atualizar
retry = Tentar novamente
mrs = { $provider ->
    [github] Pull requests
   *[other] Merge requests
}
pipelines = { $provider ->
    [github] Actions
   *[other] Pipelines
}
draft = rascunho
no-mrs = Nada aberto.
no-pipelines = Nenhuma execução ainda.
no-session = Abra uma sessão num repositório git.
no-provider = O remote deste repositório não é do GitHub nem do GitLab.
err-title = Não foi possível consultar o { $provider ->
    [github] GitHub
   *[other] GitLab
}
err-cli = { $cli } não encontrado ({ $path }). Instale com brew install { $cli } e depois { $cli } auth login.
panel-mrs = { $n ->
    [one] 1 aberto
   *[other] { $n } abertos
}

toast-ci-running = CI rodando em { $branch }
toast-ci-success = CI passou em { $branch }
toast-ci-failed = CI falhou em { $branch }
toast-view = Ver
