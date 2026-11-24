/*
 * relephant provider ABI, version 1.
 *
 * A provider is a shared object (.so) that exports a single symbol:
 *
 *     const el_provider *relephant_provider_v1(void);
 *
 * The returned descriptor must stay valid for as long as the library is
 * loaded (in practice: return a pointer to a static). The server never
 * dlclose()s a provider, so static data and background threads are safe.
 *
 * ---------------------------------------------------------------------------
 * Lifecycle
 * ---------------------------------------------------------------------------
 *   1. dlopen() + relephant_provider_v1()   -> descriptor
 *   2. descriptor->available()             (optional; false = skip provider)
 *   3. descriptor->create(host)            -> instance (NULL = failed, skip)
 *   4. descriptor->icon(instance), ->hidden(instance)   read once, cached
 *   5. query / activate / state            any number of times, concurrently
 *   6. descriptor->destroy(instance)       (only if the host unloads; the
 *                                           server process normally just exits)
 *
 * ---------------------------------------------------------------------------
 * Threading
 * ---------------------------------------------------------------------------
 *   - query, activate and state may be called concurrently from any thread.
 *     Providers must synchronise their own state.
 *   - Every function in el_host may be called from any thread, at any time
 *     between create() returning and destroy() being called. This is how a
 *     provider pushes async item updates or notifies subscribers from its own
 *     background threads.
 *   - Sink callbacks (el_item_sink, el_state_sink) are only valid for the
 *     duration of the call that received the sink.
 *
 * ---------------------------------------------------------------------------
 * Memory
 * ---------------------------------------------------------------------------
 *   - No memory ever changes owner across the boundary. There are no free()
 *     functions.
 *   - Strings are el_str: UTF-8, explicit length, NOT necessarily
 *     NUL-terminated. ptr may be NULL when len == 0.
 *   - Everything the host passes to the provider is borrowed for the duration
 *     of the call only. Copy what you want to keep.
 *   - Everything the provider passes to the host (items, states, log
 *     messages, ...) is copied by the host before the callback returns.
 *   - Strings returned by icon() must stay valid until destroy().
 *   - el_host itself and the strings in it stay valid until destroy().
 */
#ifndef RELEPHANT_PROVIDER_H
#define RELEPHANT_PROVIDER_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#ifdef __cplusplus
extern "C" {
#endif

#define RELEPHANT_ABI_VERSION 1u

/* Name of the entry point symbol, for hosts using dlsym(). */
#define RELEPHANT_PROVIDER_ENTRY "relephant_provider_v1"

/* ------------------------------------------------------------------------ */
/* Basic types                                                              */
/* ------------------------------------------------------------------------ */

typedef struct el_str {
    const char *ptr;
    size_t len;
} el_str;

typedef struct el_str_list {
    const el_str *ptr;
    size_t len;
} el_str_list;

/* EL_STR: from a string literal (length computed at compile time).
 * EL_CSTR: from any NUL-terminated string (NULL allowed). */
#define EL_STR(s) ((el_str){ (s), sizeof(s) - 1 })
#define EL_CSTR(s) el_cstr(s)
#define EL_STR_EMPTY ((el_str){ NULL, 0 })

static inline el_str el_cstr(const char *s) {
    el_str r = { s, s ? strlen(s) : 0 };
    return r;
}

typedef enum el_log_level {
    EL_LOG_ERROR = 1,
    EL_LOG_WARN = 2,
    EL_LOG_INFO = 3,
    EL_LOG_DEBUG = 4,
    EL_LOG_TRACE = 5,
} el_log_level;

/* ------------------------------------------------------------------------ */
/* Items                                                                    */
/* ------------------------------------------------------------------------ */

typedef enum el_item_type {
    EL_ITEM_REGULAR = 0,
    EL_ITEM_FILE = 1,
} el_item_type;

/* Which characters of which field matched the query, for highlighting. */
typedef struct el_fuzzy_info {
    int32_t start;          /* index of the first matched char */
    el_str field;           /* "text" or "subtext" */
    const int32_t *positions; /* matched char (not byte) indices */
    size_t positions_len;
} el_fuzzy_info;

typedef struct el_item {
    el_str identifier;      /* stable id, passed back to activate() */
    el_str text;
    el_str subtext;
    el_str icon;
    /* Provider name reported to clients. Leave empty to use the provider's
     * own name (the usual case). */
    el_str provider;
    int32_t score;          /* higher is better; host sorts by it */
    uint32_t type;          /* el_item_type */
    el_str mimetype;
    el_str preview;
    el_str preview_type;
    el_str_list state;      /* free-form state tags, e.g. "pinned" */
    el_str_list actions;    /* actions valid for activate() */
    const el_fuzzy_info *fuzzy; /* nullable */
} el_item;

/* ------------------------------------------------------------------------ */
/* Host services (passed to create())                                       */
/* ------------------------------------------------------------------------ */

typedef struct el_match {
    int32_t score;
    int32_t start;          /* index of the first matched char */
    size_t positions_len;   /* total number of matched positions */
} el_match;

typedef enum el_spawn_flags {
    /* Wrap the command with the configured terminal emulator. */
    EL_SPAWN_TERMINAL = 1u << 0,
    /* Do not prepend the launch prefix (uwsm-app, app2unit, ...). */
    EL_SPAWN_NO_PREFIX = 1u << 1,
    /* Block until the command exits and return its exit status. */
    EL_SPAWN_WAIT = 1u << 2,
} el_spawn_flags;

typedef struct el_spawn {
    el_str command;         /* run via `sh -c` */
    el_str cwd;             /* empty = inherit */
    uint32_t flags;         /* el_spawn_flags */
} el_spawn;

typedef struct el_host {
    uint32_t abi_version;   /* RELEPHANT_ABI_VERSION the host implements */
    uint32_t struct_size;   /* sizeof(el_host) as compiled into the host */
    void *data;             /* opaque, pass as first argument below */

    /* Provider-specific paths. config_path is empty if the user has no
     * config file for this provider. cache_dir exists and is writable. */
    el_str config_path;     /* e.g. ~/.config/relephant/<name>.toml */
    el_str cache_dir;       /* e.g. ~/.cache/relephant */

    void (*log)(void *data, el_log_level level, el_str message);

    /* Tell subscribed clients that the provider's data changed. value is
     * forwarded to subscribers; empty means the provider's name. */
    void (*notify_updated)(void *data, el_str value);

    /* Send an item update to the client connection that issued a query
     * (see el_query.conn_id), e.g. after a slow lookup finished. Returns
     * false if that connection is gone. */
    bool (*push_async_item)(void *data, uint64_t conn_id, el_str query,
                            const el_item *item);

    /* Score `target` against `query` with the host's fzf-style matcher.
     * Non-exact matching is case-insensitive and diacritics-insensitive;
     * exact matching is a case-sensitive substring match. Returns false when
     * there is no match. Up to `positions_cap` matched char indices are
     * written to `positions` (may be NULL), sorted ascending; out->
     * positions_len holds the total. `out` may be NULL. */
    bool (*fuzzy_match)(void *data, el_str query, el_str target, bool exact,
                        el_match *out, int32_t *positions, size_t positions_cap);

    /* Launch a command detached from the server (new session, stdio to
     * /dev/null, launch prefix and terminal wrapping applied per flags).
     * Returns the pid, or with EL_SPAWN_WAIT the exit status. Negative
     * values are -errno. */
    int64_t (*spawn)(void *data, const el_spawn *spawn);
} el_host;

/* ------------------------------------------------------------------------ */
/* Calls into the provider                                                  */
/* ------------------------------------------------------------------------ */

typedef struct el_query {
    el_str query;
    bool exact;             /* client asked for exact matching */
    bool single;            /* this provider is the only one queried */
    /* For host->push_async_item. 0 when the query doesn't come from a
     * client connection (e.g. a polling subscription); pushes then fail. */
    uint64_t conn_id;
} el_query;

typedef struct el_item_sink {
    void *ctx;
    /* Add a result. The host copies the item. */
    void (*push)(void *ctx, const el_item *item);
    /* True once the client has superseded this query; stop early. */
    bool (*cancelled)(void *ctx);
} el_item_sink;

typedef struct el_activate {
    el_str identifier;
    el_str action;
    el_str query;           /* query that produced the item */
    el_str arguments;
    bool single;
    uint64_t conn_id;
} el_activate;

typedef struct el_state_sink {
    void *ctx;
    void (*push_state)(void *ctx, el_str state);
    void (*push_action)(void *ctx, el_str action);
} el_state_sink;

typedef enum el_status {
    EL_OK = 0,
    EL_ERR_UNKNOWN_ACTION = 1,
    EL_ERR_UNKNOWN_ITEM = 2,
    EL_ERR_FAILED = 3,
    EL_ERR_PANIC = 4,       /* used by language bindings that trap panics */
} el_status;

typedef struct el_provider {
    uint32_t abi_version;   /* must be RELEPHANT_ABI_VERSION */
    uint32_t struct_size;   /* sizeof(el_provider) */

    const char *name;       /* NUL-terminated, static, e.g. "files" */
    const char *name_pretty;/* NUL-terminated, static, e.g. "Files" */

    /* Optional (may be NULL). Called before create(). */
    bool (*available)(void);

    /* Required. The host pointer stays valid until destroy(). Return NULL
     * on failure (log the reason via host->log first). */
    void *(*create)(const el_host *host);
    void (*destroy)(void *self);

    /* Optional. Read once after create(). */
    el_str (*icon)(void *self);
    bool (*hidden)(void *self); /* hide from provider lists */

    /* Required. Push zero or more results into the sink. */
    void (*query)(void *self, const el_query *query, el_item_sink *sink);

    /* Required. Return EL_OK or an el_status error. */
    uint32_t (*activate)(void *self, const el_activate *activation);

    /* Optional. `provider` is the name the client asked for (it may carry a
     * ":suffix" sub-menu). */
    void (*state)(void *self, el_str provider, el_state_sink *sink);
} el_provider;

typedef const el_provider *(*el_provider_entry_fn)(void);

/*
 * Define the entry point. Use it once per provider:
 *
 *     RELEPHANT_EXPORT_PROVIDER(files) { return &descriptor; }
 *
 * By default this defines the exported `relephant_provider_v1` symbol for
 * loading as a shared object. Compiled with -DRELEPHANT_BUILTIN it instead
 * defines `relephant_builtin_<id>`, so several providers can be linked
 * statically into the server binary without symbol clashes.
 */
#ifdef RELEPHANT_BUILTIN
#define RELEPHANT_EXPORT_PROVIDER(id) \
    const el_provider *relephant_builtin_##id(void)
#else
#define RELEPHANT_EXPORT_PROVIDER(id) \
    __attribute__((visibility("default"))) const el_provider *relephant_provider_v1(void)
#endif

#ifdef __cplusplus
}
#endif

#endif /* RELEPHANT_PROVIDER_H */
