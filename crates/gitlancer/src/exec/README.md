# Gitlancer Execution Module

This module is the process boundary for prepared Git CLI operations.

## Execution contract

- `GitCommand` carries the working directory, arguments, `GitEnv`, a `GitIntent` classification, and optional `time_limit` and `stall_limit` limits.
- `GitEnv::automation_defaults` disables terminal prompts, fixes language to `C`, and disables paging so agent-driven commands cannot block on interactive UI or localized output.
- `GitRunner` lets the typed use-case layer execute commands through static dispatch.
- `CliGitRunner` invokes the system `git` binary without exposing a Windows console window,
  records duration, emits optional command telemetry, and returns normalized `GitOutput`. Before a
  command's own `GitEnv` is applied, it removes the inherited repository, index, object store,
  discovery, ref namespace, history view, and configuration overrides listed by
  `clear_repository_overrides`, so ambient `GIT_*` variables cannot redirect it; only the listed
  variables are guaranteed to be cleared, while user configuration sources such as
  `GIT_CONFIG_GLOBAL` stay inherited. External Git fixtures share the same list.
- `GitRunner::run_bounded` captures stdout and stderr concurrently and terminates the child when either stream exceeds its budget, so a large diff cannot grow process memory without limit.
- `GitCommand::with_stall_limit` installs a no-output watchdog: when neither captured stream yields a byte for the limit, `CliGitRunner` kills Git and returns `OutputReadFailed` with `ErrorKind::TimedOut`, resetting the window on every chunk read, including the `stdout_sha256` digest path. Runners without a watchdog ignore it.
- `RecordingGitRunner` provides a non-executing boundary for command-construction tests.

A missing executable, spawn failure, non-zero exit, output-reader failure, or bounded-stream overflow is a `GitExecError`. Non-zero output retains exit code, arguments, stdout, and stderr for upper-layer diagnostics; task-diff adapters convert only the bounded overflow into `GitlancerError::DiffTooLarge`.

This module does not validate repository semantics, assemble use-case-specific arguments, parse Git output, or decide whether a mutating/network command is authorized. Those concerns belong to the domain, `git`, `parse`, and application policy layers respectively.

See the [gitlancer overview](../../README.md) and [Gitlancer Architecture](../../../../docs/workspaces/gitlancer.md).
