# relephant

A Rust rewrite of [elephant](https://github.com/abenz1267/elephant), the data
provider service behind launchers like walker. Providers plug in through a
**native C ABI** (`include/relephant/provider.h`). They can be written in any
language that can export a C function, and they're either loaded from shared
objects or **linked into the server binary**.

The socket protocol is unchanged: the same framing, and the same protobuf and
JSON messages (`proto/`). Existing clients keep working when pointed at
relephant's socket. The Go `elephant` CLI has been checked against this server
for `query`, `state` and `activate`.

relephant uses its own names throughout, so it can be installed next to Go
elephant: the binary is `relephant`, the socket
`$XDG_RUNTIME_DIR/relephant/relephant.sock`, the config dir
`~/.config/relephant`, the cache dir `~/.cache/relephant`, providers live in
`/usr/lib/relephant`, and environment variables start with `RELEPHANT_`.
Coming from Go elephant (or an earlier build of this project, which used the
elephant names), move `~/.config/elephant` to `~/.config/relephant`
(`elephant.toml` becomes `relephant.toml`) and `~/.cache/elephant` to
`~/.cache/relephant`. Clients that use elephant's socket keep working,
since relephant serves it too (see [Sockets](#sockets)). Out-of-tree providers must be rebuilt
against `relephant/provider.h`: the entry symbol is now
`relephant_provider_v1`.

## Layout

```
include/relephant/provider.h   the ABI: the only thing a provider needs
crates/relephant-abi           #[repr(C)] mirror of the header (layout-tested against cc)
crates/relephant-sdk           safe Rust provider API + export_provider! + usage history
crates/relephant               server, CLI client, provider loader
providers/desktopapplications .desktop entries (port of the Go provider)
providers/runner              executables in $PATH (port of the Go provider)
providers/echo                test provider (Rust): query/state/activate/notify/config/panics
providers/ticker              test provider (Rust): async items, polling subs, spawn, destroy
providers/hello-c             test provider (plain C, no Rust involved)
packaging/systemd             the systemd user unit
packaging/arch                Arch Linux PKGBUILD
```

## Building

```sh
make                       # server + provider .so files (release)
make test                  # unit, ABI-layout, in-process and end-to-end tests
make install PREFIX=/usr   # bin/relephant, lib/relephant/{desktopapplications,runner}.so,
                           # include/relephant/, lib/systemd/user/relephant.service
```

With cargo directly: `cargo build --workspace`, `cargo test --workspace`.

Arch Linux: `cd packaging/arch && makepkg -si` packages the committed HEAD
(the same files as `make install PREFIX=/usr`, plus the license).

### Built-in providers

Enable them with cargo features on the `relephant` crate:

```sh
cargo build --release -p relephant --features builtin-desktopapplications,builtin-runner
cargo build --release -p relephant --features builtin-all   # incl. test providers and hello-c
```

A built-in provider goes through exactly the same `el_provider` descriptor as
a loaded one. If a `.so` of the same name is also found, the built-in wins.
`relephant listproviders` shows where each provider came from.

Build the server and the `.so` files in **separate** cargo invocations (the
Makefile does). Cargo unifies features, so `cargo build --workspace
--features relephant/builtin-echo` would also build `libecho.so` with
`builtin` on, and that strips its C entry point.

## Running

```sh
relephant                               # serve (see "Sockets" below)
relephant query 'desktopapplications;fire;10[;exact]' [--json] [--async]
relephant activate 'desktopapplications;firefox.desktop;start;fire;'
relephant state desktopapplications [--json]
relephant subscribe desktopapplications [--interval MS] [--query Q]
relephant menu <name>
relephant listproviders
relephant service install|uninstall
```

Global flags: `--config DIR`, `--debug`, `--socket PATH` (also
`$RELEPHANT_SOCKET`). `RUST_LOG` is honoured.

### Sockets

The server listens on its own socket,
`$XDG_RUNTIME_DIR/relephant/relephant.sock`, and also on Go elephant's,
`$XDG_RUNTIME_DIR/elephant/elephant.sock`, so clients made for elephant
(walker, the `elephant` CLI) work unchanged. If another process (Go elephant,
say) is still listening on elephant's socket, relephant leaves it alone,
serves only its own, and logs a warning naming that process:

```
[2026-11-24T20:59:37.394Z WARN  relephant] not serving elephant's socket: /run/user/1000/elephant/elephant.sock is in use by elephant (pid 1234)
```

A leftover socket file nobody listens on is replaced. On exit relephant
removes only the socket files it made. With `--socket` or
`$RELEPHANT_SOCKET`, that socket is the only one. Its own socket being in use
is an error.

Providers are searched in `$RELEPHANT_PROVIDER_DIR` (colon-separated, replaces
the defaults), else `/usr/lib/relephant`, `/usr/lib64/relephant`,
`/usr/local/lib{,64}/relephant`, `/lib{,64}/relephant` and the config dirs, all
recursively. Any `*.so` exporting `relephant_provider_v1` is a provider.

### As a systemd user service

The unit (`packaging/systemd/relephant.service`) starts relephant with the
graphical session, so it gets the Wayland session environment, and restarts
it if it fails.

- **Package or `make install`:** the unit is installed to
  `$PREFIX/lib/systemd/user/`. Enable it with

  ```sh
  systemctl --user enable --now relephant.service
  ```

- **Anything else** (`cargo install`, a binary in `~/bin`, a build tree):

  ```sh
  relephant service install     # alias: enable
  relephant service uninstall   # alias: disable
  ```

  `install` writes `~/.config/systemd/user/relephant.service` (honouring
  `$XDG_CONFIG_HOME`) with `ExecStart=` set to the running binary's path,
  then runs `systemctl --user daemon-reload` and `systemctl --user enable
  --now relephant.service`. Running it again after moving the binary
  rewrites the unit. A unit there takes precedence over a packaged one.
  `uninstall` runs `systemctl --user disable --now relephant.service`,
  removes that file and reloads.

### Configuration

`~/.config/relephant/relephant.toml` (or `$XDG_CONFIG_DIRS/relephant/`):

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

- Export `const el_provider *relephant_provider_v1(void)`, returning a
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
#include <relephant/provider.h>

static void *create(const el_host *host) { /* ... */ }
/* ... destroy, query, activate ... */

static const el_provider descriptor = {
    .abi_version = RELEPHANT_ABI_VERSION, .struct_size = sizeof(el_provider),
    .name = "hello", .name_pretty = "Hello",
    .create = create, .destroy = destroy, .query = query, .activate = activate,
};

RELEPHANT_EXPORT_PROVIDER(hello) { return &descriptor; }
```

`cc -shared -fPIC -fvisibility=hidden -I include hello.c -o hello.so`. With
`-DRELEPHANT_BUILTIN`, the macro defines `relephant_builtin_hello` instead, for
static linking (see `crates/relephant/build.rs`). `providers/hello-c` is a
complete example.

### In Rust

```rust
use relephant_sdk::*;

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
`host.load_config::<T>()` and `relephant_sdk::history::History`.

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
- **Names:** binary, socket, config/cache dirs, provider dirs and
  environment variables use `relephant` instead of `elephant` (see the top),
  so both can run side by side. relephant also serves elephant's socket
  when it's free (see [Sockets](#sockets)).
- **`service`:** `install`/`uninstall` (with `enable`/`disable` as aliases)
  point the unit at the running binary and also start/stop it.
- **State files:** history and pins are JSON
  (`~/.cache/relephant/desktopapplications_{history,pinned}.json`,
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
- **Socket startup:** the server refuses to start if another process is
  already listening on its own socket, and names that process.
- **Fuzzy matching:** uses `nucleo-matcher` (same scoring model as fzf).
  Scores are close to the Go version's, not identical.

## License

GPL-3.0, like the original.
