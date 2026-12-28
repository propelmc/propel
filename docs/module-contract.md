# The module contract

`propel` is one command in front of several programs. Each is a **module** in a repository of its own:
`propel box …` runs `propel-box …`, `propel dev …` runs `propel-dev …`. To whoever types them they are one
tool, so they behave as one. These are the rules that every module follows, and `propel` itself too.

[`scripts/check-module.sh`](../scripts/check-module.sh) checks what can be checked without a server. Every
module's CI runs it.

## How `propel` runs a module

`propel NAME ARGS…` runs the module's program with `ARGS…` as they are, in place of itself. What the user
gave before the name comes as variables:

| Variable | Means |
|---|---|
| `PROPEL_JSON=1`, `PROPEL_QUIET=1`, `PROPEL_VERBOSE=N` | `--json`, `--quiet`, `--verbose` given N times |
| `PROPEL_HOST` | `--host` |
| `PROPEL_HOME` | Propel's home |
| `PROPEL_BIN` | the `propel` that runs the module |
| `PROPEL_ENGINE` | the runtime's program, which only programs run |

A variable means the same as its option, and the option wins. Empty or `0` is off; `PROPEL_VERBOSE` is then none.

`propel doctor` runs `PROGRAM --doctor --json`, for ten seconds at most. The answer is
`{"checks": [{"id", "title", "status", "summary", "fix"?, "detail"?}]}`. An `id` begins with the module's
name and a dot (`box.runtime`). `status` is `pass`, `warn`, `fail` or `skip`. The exit code is 1 when a check
failed. It never wakes a sleeping runtime.

`PROGRAM --version` prints `propel-NAME VERSION`.

## Exit codes

The exit code follows from the error's code alone, and is the same in every module. The one exception is
`cancelled`: 130 or 143, by the signal. They begin at 10, as `propel box run -- COMMAND` ends with the
command's own code, and test tools use the low ones.

| Exit code | Means | Error codes | Of these `retryable` |
|---|---|---|---|
| 0 | It worked. Also the normal end by Ctrl-C of something that runs until Ctrl-C | | |
| 1 | A bug in Propel, or a failed check of `doctor`. If the runtime can't be reached, `propel doctor` ends with that error's code instead | `internal`, and every code that isn't in this table | |
| 10 | The check failed: `--expect` didn't come, or not in time. Or the time that `--timeout` gives was over | `expect_not_matched`, `timeout` | |
| 11 | The server didn't get up, crashed or was too busy for it (`server_busy`; that one runs on). Also a failed download | `boot_failed`, `restore_failed`, `guest_crashed`, `step_failed`, `snapshot_stale`, `unsupported_snapshot`, `flush_failed`, `download_failed`, `remote_fetch_failed`, `remote_store_failed`, `server_busy` | `download_failed`, `remote_fetch_failed`, `remote_store_failed`, `server_busy` |
| 12 | The user's plugin didn't build, load or start, or a console command threw an exception | `build_failed`, `plugin_failed`, `plugin_load_failed`, `command_failed` | |
| 13 | Propel itself: not there, too old, full or busy | `daemon_unreachable`, `unauthorized`, `version_mismatch`, `capacity_exhausted`, `env_unsupported`, `not_implemented`, `infra_kvm_entry_failed`, `in_use` | `daemon_unreachable`, `capacity_exhausted`, `infra_kvm_entry_failed` |
| 14 | Something is wrong in the command or in `propel.toml` | `invalid_argument`, `recipe_invalid`, `not_found`, `name_conflict`, `durable_ineligible` | |
| 130, 143 | Stopped by Ctrl-C or SIGTERM before the end. 130 also when a question was answered with no and the command ends there | `cancelled` | |
| any | In `propel box run -- COMMAND`: the command's own. 126: it couldn't be run, 127: it wasn't found | | |

A failed download isn't `retryable` when the file isn't there (HTTP 404).

A new error code gets its place in this table first. The runtime has exit codes of its own, which no user
sees.

## Commands and options

1. Every module takes `--json`, `-q`/`--quiet`, `-v`/`--verbose`, `--host URL`, `-h`/`--help` and `--version`,
   before and after its subcommand. After a `--`, everything belongs to the command that follows it.
2. `help` is `--help`, and `help SUBCOMMAND` is `SUBCOMMAND --help`. The help lists the subcommands under
   `Commands:`, a line for each: two spaces, the name, two spaces or more, what it does. Only `propel` itself
   has two groups: the modules under `Commands:`, its own commands under `Platform:`.
3. One word has one meaning:

   | Word | Means | Don't say |
   |---|---|---|
   | runtime | the program behind all modules | engine, daemon, Propel server |
   | server | a Minecraft server that runs, whoever started it | instance |
   | box | a server that `propel box` started | |
   | session | a running `propel dev`, in a terminal or in the background | |
   | snapshot | a server as it was at one moment, with its memory, that others start from | base, base server; layer only with `-v` and in docs of the inside |
   | saved server | the files of a box that `propel box snapshot` keeps for `--from` | snapshot |
   | recipe | a `propel.toml` | |
   | dev world | what `propel dev` keeps between servers | |
   | built as a whole | a snapshot of a server that started with all its plugins | |
   | loaded anew, into a snapshot of the rest | said of plugins: the server was there already, and only they started | layer, base |

4. One option has one meaning. Who needs it takes this one:

   | Option | Means |
   |---|---|
   | `--name NAME` | what the thing is called |
   | `-y`, `--yes` | don't ask |
   | `--force` | also if it is in use |
   | `--all` | every one of them |
   | `--eula` | I accept Minecraft's EULA |
   | `--recipe PATH` | the server from this recipe |
   | `--from NAME` | the server from this saved one |
   | `--project [DIR]` | the server and the plugin of this project |
   | `--mem SIZE` | the server's memory (`memory_mib` in a recipe) |
   | `--refresh` | look for newer builds |
   | `--no-layers` | build the server as a whole |
   | `--no-cache` | build it anew, and keep nothing |
   | `--detach` | run it in the background, and return once it is ready |
   | `--wait` | return only once it is ready, and fail if it doesn't get there |
   | `--timeout DUR` | how long the thing may take. With `--detach`, `--wait` or `reload`: how long to wait for it. It goes on then |
   | `--fresh-world` | delete the dev world, and start it and all data over. No question is asked |
   | `--fresh-data` | give the plugins that start with the user's new data |
   | `--wait-capacity DUR` | how long to wait for room |
   | `-f`, `--follow` and `--tail N` | go on with new lines, and only the last N. For logs only |

   What deletes something counts only for as long as somebody waits for it, and only for the run that it was
   asked for. A command that fails or is broken off has deleted nothing, unless it failed after the build. It
   says so then. Nothing goes later because of it.
5. `-q`, `-v`, `-h`, `-y` and `-f` are the only short forms.
6. The same act has the same verb: `run`, `start`, `stop`, `reload` (build, and take a fresh server), `exec`,
   `logs`, `cp`, `snapshot` (keep a server's files as a saved server), `ls`, `prune`, `status`.
7. Whoever starts something with `--detach` is told whether it was started or ran already: `started` in the
   JSON, also in the `details` of an error where it goes on. A script ends only what it has started.
   `propel dev stop` ends any session of the project, also one in somebody's terminal.
8. A duration is `500ms`, `30s` or `1m30s`; a bare number is seconds. A size is `512M` or `2G`; a bare number
   is MiB. What is printed says `MiB` and `GiB`.
9. A server is written `paper@1.21.11`, wherever one is named.

## Output

1. What was asked for goes to stdout. Everything else goes to stderr: progress, hints, warnings, errors.
2. With `--json` a command prints exactly one object, on one line. On success it is on stdout. On failure it
   is on stderr, after any progress:
   `{"error": {"code", "message", "retryable", "details"?, "hint"?}}`. `retryable` says whether the same
   command can work later with nothing changed.
3. A command with a report (`run`, `doctor`) prints it on stdout in both cases, with the error in it and
   nothing after it.
4. In `propel box run --json -- COMMAND` stdout is the command's. The report is the last line of stderr.
5. A command that has no JSON says so and ends with 14. It never prints text instead. Only `--help` and
   `--version` are always text.
6. Colours and moving lines only on a terminal. No colours with `NO_COLOR`.
7. `-q` prints only results, warnings and errors, also with `--json`. `-v` adds the runtime's own words.
8. A warning about a snapshot is said each time the snapshot is used, not only when it is built.

## Errors

1. One sentence says what is wrong, in the user's words. One line after it says what to do.
2. A command in that line shows or fixes this very case. Run it before you write it down.
3. The same problem has the same line in every module:

   | Problem | Line |
   |---|---|
   | The runtime isn't installed | `Install it with 'propel install MODULE'` |
   | The runtime doesn't answer | `Run 'propel doctor' to see what is wrong` |
   | Runtime and module don't fit together | `Run 'propel update'` |
   | No room for a server | `'propel status' shows what is running` |
   | The disk is full | `'propel prune --all' frees what can be made again` |
   | A download failed | `Try again. Is the network up?` |
   | The EULA isn't accepted | `Accept it (https://aka.ms/MinecraftEULA) with --eula, or with eula = true in propel.toml` |

4. Nobody is told to run `propel-engine`.
5. A module names `propel status` and `propel prune` from the release of `propel` on that has them. Until then
   it names the nearest thing that works.

## Defaults and questions

1. A default that the user's plugin can feel (memory, CPUs, Paper version, world, network) is the runtime's.
   A module with a good reason for another one prints the value and where to change it, each time.
2. A default that is only about speed is the module's own business.
3. What a module found by itself (a recipe, a jar, a world) is printed with its path and its age.
4. Without a terminal on stdin nobody is asked, and with `--json` never. A command that needs an answer ends
   with 14 and names the option that gives it.
5. Ask before deleting what can't be made again. Don't ask otherwise.

## Borders

1. A module changes only its own servers and snapshots. It gives its name to the runtime as their `owner`.
   Only `propel` itself may end any of them, when the user asks for it. It ends no server that a session of
   `propel dev` runs on, as only the session can save its world: `propel dev stop` does.
2. Everybody may show everything, with its owner and how to stop it.
3. Propel's own files are in its home, a project's are in `.propel/`, which is never committed, and what is to
   be committed is beside `propel.toml`. Each file has one writer. Others may read these:

   | File | Writer | What others may read in it |
   |---|---|---|
   | `.propel/session.json` | `propel dev` | What runs of the project, see below |
   | `.propel/session.lock` | `propel dev` | Nothing in it: whether it is locked, see below |
   | `.propel/session.log`, `.propel/session.log.1` (on Windows also `session.1.log` and so on, where another program has the first one open) | `propel dev` | Nothing: `propel dev logs` prints it |
   | `.propel/session.reload.*`, `.fresh-data.*`, `.fresh-world.*`, `.stop.*` | `propel dev` | Nothing: how its own commands ask the session for something |
   | `dev-cache/sessions/NAME.json` in Propel's home | `propel dev` | `project`: the folder of a session, as an absolute path. See below |
   | `.propel/dev-world/`, in native mode `.propel/native/dev-world/` | `propel dev` | `NAME/`: the world, with its nether, end and players. `@plugins/PLUGIN/`: a plugin's data |
   | `build/propel/metadata.json` | `propel dev` | `jarPath`: the built plugin, relative to the project. `version`. `pluginName`: missing if the project has no `plugin.yml` or `paper-plugin.yml`, and for a moment after each build |
   | `box-saved/NAME/` in Propel's home | `propel box` | `propel.toml`: a recipe for this saved server. It can't be made again, so it stays after `propel uninstall`, which says so |
   | `box-recipes/` in Propel's home | `propel box` | Nothing: the recipes that its servers were started with, for `propel box snapshot` |

   In `session.json`, a key that has no value is left out, and a reader accepts keys that it doesn't know:

   | Key | |
   |---|---|
   | `working` | `true`: wait, as the rest may still change |
   | `doing` | While `working` is `true`: the step that takes a while just now, in words. Often left out |
   | `server` | The id of the server that the plugin runs on. Left out: there is none |
   | `address` | Where players join: `127.0.0.1:PORT`. Left out without a `server` |
   | `ports` | The server's other ports that `propel.toml` names: a list of `number` (there) and `address` (here). Left out without any |
   | `problem` | Why the last save is on no server: `code`, `message` and `lines`. Left out: it is on one |
   | `code_from` | When the build began that runs there, in milliseconds since 1970 |
   | `port` | Connect to it on loopback and wait for one byte: then the session has looked for new saves, so read the file again. Without that, `server` may still have the code from before the last save |
   | `pid` | The session's process |
   | `pid_since` | When that process began, in milliseconds since 1970. Name or signal `pid` only if a process with that id runs here that began then (within 2 s): in a container the ids are others, and they come again |
   | `kept` | `world` or `data`: the last reload was to start that over and did not, as no new server came or nobody waited any more |
   | `started_over` | `world` or `data`: the last reload has started that over, also if it failed after that |
   | `started_over_plugins` | Beside `started_over` = `data`: a list of the plugins that had the data. Empty where no other plugin had any |
   | `options` | What the session was started with: the names of the options with their values, `""` for one without. `--fresh-world` and `--refresh` only until the first start is over |
   | `start_problem` | Why a session in the background has ended before it ever was ready: `code`, `message` and `lines`, as in `problem`. It is only there once that session is over. `problem` beside it says that the world is lost, too |

   `session.json` says what runs only while `session.lock` is locked. A session holds that lock until it ends.
   A session that has saved its world deletes the file. It stays behind in three cases: the session was killed;
   it could not save its world, and `problem` says why (`flush_failed`); or it never was ready, and
   `start_problem` says why. The last two can come together. The next session replaces it, and
   `propel dev --detach` empties it before it starts one. An empty `session.json`, or one that can't be read,
   says nothing: not that something runs, and not that a world is saved. It is also empty when the disk was full.

   The lock is a record lock on the whole file: on Linux and macOS look with `fcntl` and `F_GETLK`, which takes
   nothing. `flock` doesn't see it. On Windows take it with `LockFileEx` and give it back at once; `propel dev`
   tries again. `propel dev clean` holds it for a moment too, so a `server` that the runtime doesn't know is
   none.

   `dev-cache/sessions/NAME.json` is how `propel status` finds the sessions of all projects. `NAME` is the name
   of the session's server (`dev-461ecaf6826c-shop`). The session writes it as it begins and removes it as it
   ends. It counts only while `.propel/session.lock` in that folder is locked: then `.propel/session.json` there
   has the rest. While the folder isn't there or can't be read, nobody can tell whether the session runs, and
   nothing may take it for over. What a killed session left is removed by the next session of any project, and
   only if the project's folder is there and its lock is free. Without the file, `propel` can't see a session that
   runs: `propel status` doesn't list it, `propel stop NAME` ends its server after the usual question, and
   `propel uninstall` notices only its server, in a runtime that is awake. `propel uninstall` removes the file
   with `dev-cache`.
4. A new key in `propel.toml` works in every module, or the module says that it leaves it out. `[dev]` is
   `propel dev`'s own: `port` and `mode`, as its options. The other modules leave the table out before they give
   the recipe to the runtime, as runtimes up to 0.3.1 refuse it. Newer ones ignore it.
5. Every command in a README or a help text is run in CI. One that needs a server is run at least up to where
   it asks the runtime.
