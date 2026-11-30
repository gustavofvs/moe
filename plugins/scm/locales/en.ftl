refresh = Refresh
retry = Try again
mrs = { $provider ->
    [github] Pull requests
   *[other] Merge requests
}
pipelines = { $provider ->
    [github] Actions
   *[other] Pipelines
}
draft = draft
no-mrs = Nothing open.
no-pipelines = No runs yet.
no-session = Open a session in a git repo.
no-provider = This repo's remote isn't on GitHub or GitLab.
err-title = Couldn't reach { $provider ->
    [github] GitHub
   *[other] GitLab
}
err-cli = { $cli } not found ({ $path }). Install it with brew install { $cli }, then { $cli } auth login.
panel-mrs = { $n ->
    [one] 1 open
   *[other] { $n } open
}

toast-ci-running = CI running on { $branch }
toast-ci-success = CI passed on { $branch }
toast-ci-failed = CI failed on { $branch }
toast-view = View
