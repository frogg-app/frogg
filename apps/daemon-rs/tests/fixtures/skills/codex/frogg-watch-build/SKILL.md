---
name: frogg-watch-build
description: "Wait for a CI run (GitHub Actions) and report how it ended without spending tokens on it. Use after a push, a pull request or a release dispatch, when the user asks to watch, monitor or babysit a build, or whenever you would poll `gh run` in a loop or start another agent to do so."
---

# Watch a build

Do not poll, write your own loop, or start an agent to wait. Run this as a **background** command
and end your turn; you are told when it is over:

```sh
frogg ci watch <run number or address>
```

- Run it alone, not inside a script or after other commands: frogg recognises it and shows
  the user "Waiting for build" with the run's progress.
- Give it the longest background time limit your tools allow; builds are slow.
- Without a run it takes the newest on the current branch. Just after a push the new run may not
  exist yet, so find its number first: `gh run list --commit <full sha>`.
- `--repo owner/name` for another repository.
- `--then <workflow>` goes on to a run that this one starts, such as a release.

It prints nothing until the end, then the result, and for a failure the job, the step and its
errors. Exit code 0: passed. 1: it did not. 2: it could not be watched.

When it is over, tell the user the result. After a failure read the errors it printed before you
fetch a whole log.

It needs the `gh` CLI. For another forge, wait in one quiet background command.
