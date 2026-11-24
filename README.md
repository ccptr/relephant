# elephant (Rust)

A Rust rewrite of [elephant](https://github.com/abenz1267/elephant), the data
provider service behind launchers like walker. Providers plug in through a
**native C ABI** (`include/elephant/provider.h`). They can be written in any
language that can export a C function, and they're either loaded from shared
objects or **linked into the server binary**.

The socket protocol is unchanged: the same framing, and the same protobuf and
JSON messages (`proto/`). Existing clients keep working. The Go `elephant`
CLI has been checked against this server for `query`, `state` and `activate`.

## Layout

```
include/elephant/provider.h   the ABI: the only thing a provider needs
crates/elephant-abi           #[repr(C)] mirror of the header (layout-tested against cc)
crates/elephant-sdk           safe Rust provider API + export_provider! + usage history
crates/elephant               server, CLI client, provider loader
providers/desktopapplications .desktop entries (port of the Go provider)
providers/runner              executables in $PATH (port of the Go provider)
providers/echo                test provider (Rust): query/state/activate/notify/config/panics
providers/ticker              test provider (Rust): async items, polling subs, spawn, destroy
providers/hello-c             test provider (plain C, no Rust involved)
```

## Building

```sh
make                       # server + provider .so files (release)
make test                  # unit, ABI-layout, in-process and end-to-end tests
make install PREFIX=/usr   # bin/elephant, lib/elephant/{desktopapplications,runner}.so, include/
```

With cargo directly: `cargo build --workspace`, `cargo test --workspace`.

### Built-in providers

Enable them with cargo features on the `elephant` crate:

```sh
cargo build --release -p elephant --features builtin-desktopapplications,builtin-runner
cargo build --release -p elephant --features builtin-all   # incl. test providers and hello-c
```

A built-in provider goes through exactly the same `el_provider` descriptor as
a loaded one. If a `.so` of the same name is also found, the built-in wins.
`elephant listproviders` shows where each provider came from.

Build the server and the `.so` files in **separate** cargo invocations (the
Makefile does). Cargo unifies features, so `cargo build --workspace
--features elephant/builtin-echo` would also build `libecho.so` with
`builtin` on, and that strips its C entry point.

## Running

```sh
elephant                               # serve on $XDG_RUNTIME_DIR/elephant/elephant.sock
elephant query 'desktopapplications;fire;10[;exact]' [--json] [--async]
elephant activate 'desktopapplications;firefox.desktop;start;fire;'
elephant state desktopapplications [--json]
elephant subscribe desktopapplications [--interval MS] [--query Q]
elephant menu <name>
elephant listproviders
elephant service enable|disable
```

Global flags: `--config DIR`, `--debug`, `--socket PATH` (also
`$ELEPHANT_SOCKET`). `RUST_LOG` is honoured.

Providers are searched in `$ELEPHANT_PROVIDER_DIR` (colon-separated, replaces
the defaults), else `/usr/lib/elephant`, `/usr/lib64/elephant`,
`/usr/local/lib{,64}/elephant`, `/lib{,64}/elephant` and the config dirs, all
recursively. Any `*.so` exporting `elephant_provider_v1` is a provider.

### Configuration

`~/.config/elephant/elephant.toml` (or `$XDG_CONFIG_DIRS/elephant/`):

| key | default | |
|---|---|---|
| `ignored_providers` | `[]` | provider names not to load |
| `provider_hosts` | `{}` | `name = ["host", …]`: load only on those hosts |
| `launch_prefix` | `""` | overrides auto-detection |
| `auto_detect_launch_prefix` | `true` | app2unit, `uwsm-app --`, niri, `systemd-run --user --scope` |
| `terminal_cmd` | `""` | default: `$TERMINAL -e` or the first known terminal found |
| `overload_local_env` | `false` | `.env` values override the environment |
| `before_load` | `[]` | `[{ command = "...", must_succeed = false }]` |

`.env` files in config dirs are loaded at startup. Each provider reads
`<config dir>/<name>.toml`.

## The provider ABI

Read the header; it's the spec. The short version:

- Export `const el_provider *elephant_provider_v1(void)`, returning a
  static descriptor: name, `create`/`destroy`, `query`, `activate`, plus
  optional `available`, `icon`, `hidden`, `state`.
- `create` receives an `el_host`: host services usable from any thread
  until `destroy`:
  - `log`
  - `notify_updated`: wakes realtime subscribers
  - `push_async_item`: sends a late result to the querying connection
  - `fuzzy_match`: the host's fzf-style matcher with highlight positions,
    so every provider ranks consistently
  - `spawn`: detached launch with the launch prefix and terminal wrapping
    applied, optionally waiting for exit
  - the provider's `config_path` and `cache_dir`
- Results are pushed into an `el_item_sink`, states into an `el_state_sink`.
  **No memory changes owner across the boundary.** Strings are
  `{ptr, len}`, borrowed for the call, and each side copies what it keeps.
  There are no free functions.
- `query`/`activate`/`state` may be called concurrently; providers lock
  their own state.
- Version checks go both ways: `abi_version` and `struct_size`. The host
  rejects descriptors with NULL required functions, bad names (empty,
  whitespace, `:`) or a different ABI version.
- Libraries are never `dlclose`d, so background threads and static data
  are safe.

### In C

```c
#include <elephant/provider.h>

static void *create(const el_host *host) { /* ... */ }
/* ... destroy, query, activate ... */

static const el_provider descriptor = {
    .abi_version = ELEPHANT_ABI_VERSION, .struct_size = sizeof(el_provider),
    .name = "hello", .name_pretty = "Hello",
    .create = create, .destroy = destroy, .query = query, .activate = activate,
};

ELEPHANT_EXPORT_PROVIDER(hello) { return &descriptor; }
```

`cc -shared -fPIC -fvisibility=hidden -I include hello.c -o hello.so`. With
`-DELEPHANT_BUILTIN`, the macro defines `elephant_builtin_hello` instead, for
static linking (see `crates/elephant/build.rs`). `providers/hello-c` is a
complete example.

### In Rust

```rust
use elephant_sdk::*;

struct Hello { host: Host }

impl Provider for Hello {
    fn new(host: Host) -> Result<Self, String> { Ok(Hello { host }) }
    fn query(&self, q: &Query, out: &mut ItemSink) {
        if let Some(m) = self.host.fuzzy_match(q.text, "hello", q.exact) {
            out.push(&Item { score: m.score, ..Item::new("hello", "Hello") });
        }
    }
    fn activate(&self, _: &Activation) -> Result<(), ActivateError> { Ok(()) }
}

export_provider!(Hello, name: "hello", pretty: "Hello");
```

The crate needs `crate-type = ["cdylib", "rlib"]` and a `builtin = []`
feature (see `providers/echo/Cargo.toml`). The SDK traps panics at the
boundary (they become `EL_ERR_PANIC` and a log line) and offers
`host.load_config::<T>()` and `elephant_sdk::history::History`.

## desktopapplications

Covers what the Go provider does, except where noted below:

- XDG application dirs are scanned recursively. Ids are file names, and the
  first dir wins, so a user `Hidden=true` file masks the system entry.
- Desktop entries are parsed per the spec: localised keys
  (`lang_COUNTRY@MODIFIER` fallback chain), escapes, `\;` in lists,
  `Type≠Application` skipped, and only the actions listed in `Actions=`.
- `Exec` is parsed per the spec too. Field codes are dropped, `%i %c %k`
  are expanded, and arguments are shell-quoted before `sh -c`.
- Filtering: `OnlyShowIn`/`NotShowIn`/`NoDisplay`.
- Ranking: fuzzy scoring over name, exec, generic name, keywords and
  comment, plus history.
- Features: pins (pin/unpin/pinup/pindown), aliases, blacklist regexps,
  application actions.
- Launching: terminal apps, the `Path=` working directory, and the `edit`
  action (system files are edited as a copy and saved to
  `~/.local/share/applications` only if changed).
- Live reload: inotify, debounced, and subscribers are notified.

Config (`desktopapplications.toml`): `icon`, `min_score` (30),
`action_min_score` (20), `show_actions`, `show_generic`,
`show_actions_without_query`, `history`, `history_when_empty`,
`only_search_title`, `icon_placeholder`, `aliases`, `blacklist`, `locale`,
`hide_from_providerlist`.

## runner

Runs the executables in `$PATH` (the server's), like the Go provider:

- Every executable file directly in a `$PATH` dir (symlinks followed),
  de-duplicated by name. Or, with `explicits`, only the listed commands.
- Actions `run` and `runterminal`. Activation arguments are appended to
  the command.
- Ranking: fuzzy score over the name (and alias), plus history.
- When a single-provider query matches nothing, a `generic` item
  (`run: <query>`) runs the query itself as a shell command.
- Identifiers are the md5 of the binary name, as in Go.

Config (`runner.toml`): `icon` (`utilities-terminal`), `min_score` (50),
`history`, `history_when_empty`, `generic_text` (`"run: "`),
`hide_from_providerlist`, and

```toml
[[explicits]]
exec = "firefox --private-window"
alias = "private"
```

Changes from Go: binary names are shell-quoted when run (Go ran names such
as `[` or ones with spaces unquoted), an unknown identifier is an error
instead of running just the arguments, the generic item isn't offered for an
empty query, and generic runs aren't recorded in the history. `$PATH` is
scanned once at startup, as in Go: newly installed binaries show up after
a restart.

## Differences from the Go version

- **Not ported yet:**
  - `window_integration` and `wm_integration` (wlr foreign-toplevel
    focusing, niri/Hyprland workspace moves). They're accepted in the
    config but ignored, with a warning.
  - The `generate doc/config` and `community` commands.
  - `name_pretty` from provider config (the descriptor's name is static).
- **State files:** history and pins are JSON
  (`~/.cache/elephant/desktopapplications_{history,pinned}.json`,
  `runner_history.json`). Existing Go `.gob` files aren't read.
- **Fixed along the way:**
  - Pin reordering is persisted.
  - `action_min_score` is applied to actions.
  - History length-delta is deterministic.
  - Polling-subscription queries no longer leak a provider's async items
    onto the subscriber's connection.
  - `maxresults <= 0` means unlimited.
- **Always answered:** activation and state requests for unknown providers
  still get `ActivationFinished` / `StatusDone`, so clients don't hang.
- **Socket startup:** the server refuses to start if another instance is
  already listening on the socket.
- **Fuzzy matching:** uses `nucleo-matcher` (same scoring model as fzf).
  Scores are close to the Go version's, not identical.

## License

GPL-3.0, like the original.
