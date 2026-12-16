---
name: frogg-delegate
description: "Split a task across parallel frogg agents, each in its own worktree, then review and bring the results back. Use when work has independent parts (separate features, a fix plus its tests, several files that do not touch), when the user asks to parallelise, fan out, or run agents in the background, or when a long job should not block this conversation."
---

# Delegate work to parallel agents

You are running inside frogg, which gives you tools to create and manage other agents
(`create_agent`, `create_workspace`, `send_agent_prompt`, `get_agent_status`,
`get_agent_activity`, `list_agents`, `archive_agent`). If those tools are not available,
the same operations exist on the `frogg` CLI (`frogg agent run --help`).

## Decide whether to delegate

Delegate only parts that are **independent**: they touch different files or can be merged in
any order. Keep in this conversation anything that needs the user's judgement, and any part the
others depend on. Two to four agents is the useful range; more mostly produces merge work.

## Brief each agent

Each agent starts with none of your context. Its prompt must stand alone:

- the goal and the definition of done (tests to pass, behaviour to show)
- the files and entry points you already found, so it does not re-derive them
- constraints: what not to touch, conventions, commands that verify the work
- what to report back: a short summary, the branch, anything left undone

## Isolate

Give every agent that edits code its own worktree workspace (`create_workspace` with
worktree isolation, or `frogg agent run --new-workspace worktree`). Agents sharing a checkout
overwrite each other. Read-only research can share the current workspace.

The project's `frogg.json` `worktree.setup` runs in each new worktree; if a worktree comes up
without dependencies installed, see the `project-config` skill.

## Monitor without blocking

Start the agents, tell the user what is running, and keep working. Check in with
`get_agent_status` / `get_agent_activity` rather than waiting on one agent at a time. An agent
waiting on a permission shows up in `list_pending_permissions`; surface it to the user instead
of approving on their behalf.

## Bring it back

For each finished agent: read its summary, review its diff, run the verification it claimed.
Merge or cherry-pick the branches in dependency order, resolve conflicts here, and run the
checks once more on the combined result. Archive agents and workspaces you are done with.

Report to the user per agent: what it did, whether it verified, what is left.

More: https://frogg.app/docs/using-frogg/agents/
