/*
 * hello-c: a provider written in plain C against include/relephant/provider.h,
 * with no Rust involved. Exercises: available(), create/destroy with
 * per-instance state, icon(), host fuzzy matching with highlight positions,
 * sink cancellation, activate() status codes, host logging, notify_updated,
 * and state().
 *
 *   cc -shared -fPIC -fvisibility=hidden -I../../include hello.c -o hello_c.so
 */
#include <relephant/provider.h>

#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>

static const char *const FRUITS[] = {
    "apple", "banana", "cherry", "dragonfruit", "elderberry", "fig", "grape",
};
#define N_FRUITS (sizeof(FRUITS) / sizeof(FRUITS[0]))

typedef struct hello {
    const el_host *host;
    atomic_uint activations;
} hello;

static void say(hello *h, el_log_level level, const char *msg) {
    h->host->log(h->host->data, level, EL_CSTR(msg));
}

static bool hello_available(void) {
    return getenv("HELLO_C_DISABLE") == NULL;
}

static void *hello_create(const el_host *host) {
    if (host->abi_version != RELEPHANT_ABI_VERSION || host->struct_size < sizeof(el_host))
        return NULL;
    hello *h = calloc(1, sizeof *h);
    if (!h)
        return NULL;
    h->host = host;
    atomic_init(&h->activations, 0);
    say(h, EL_LOG_DEBUG, "hello from C");
    return h;
}

static void hello_destroy(void *self) {
    free(self);
}

static el_str hello_icon(void *self) {
    (void)self;
    return EL_STR("face-smile");
}

static void hello_query(void *self, const el_query *q, el_item_sink *sink) {
    hello *h = self;
    static const el_str actions[] = { { "log", 3 }, { "notify", 6 } };
    char subtext[64];
    snprintf(subtext, sizeof subtext, "activated %u times", atomic_load(&h->activations));

    for (size_t i = 0; i < N_FRUITS; i++) {
        if (sink->cancelled(sink->ctx))
            return;

        el_str name = EL_CSTR(FRUITS[i]);
        int32_t positions[32];
        el_match m = { 0 };
        el_fuzzy_info fuzzy = { 0 };

        if (q->query.len > 0) {
            if (!h->host->fuzzy_match(h->host->data, q->query, name, q->exact, &m,
                                      positions, 32))
                continue;
            fuzzy.start = m.start;
            fuzzy.field = EL_STR("text");
            fuzzy.positions = positions;
            fuzzy.positions_len = m.positions_len < 32 ? m.positions_len : 32;
        }

        el_item item = {
            .identifier = name,
            .text = name,
            .subtext = EL_CSTR(subtext),
            .icon = EL_STR("face-smile"),
            .score = m.score,
            .type = EL_ITEM_REGULAR,
            .actions = { actions, 2 },
            .fuzzy = q->query.len > 0 ? &fuzzy : NULL,
        };
        sink->push(sink->ctx, &item);
    }
}

static bool str_eq(el_str a, const char *b) {
    el_str bb = EL_CSTR(b);
    return a.len == bb.len && (a.len == 0 || memcmp(a.ptr, bb.ptr, a.len) == 0);
}

static uint32_t hello_activate(void *self, const el_activate *a) {
    hello *h = self;
    bool known = false;
    for (size_t i = 0; i < N_FRUITS; i++)
        known |= str_eq(a->identifier, FRUITS[i]);
    if (!known)
        return EL_ERR_UNKNOWN_ITEM;

    if (str_eq(a->action, "log")) {
        char msg[128];
        snprintf(msg, sizeof msg, "activated %.*s", (int)a->identifier.len, a->identifier.ptr);
        say(h, EL_LOG_INFO, msg);
    } else if (str_eq(a->action, "notify")) {
        h->host->notify_updated(h->host->data, EL_STR_EMPTY);
    } else {
        return EL_ERR_UNKNOWN_ACTION;
    }
    atomic_fetch_add(&h->activations, 1);
    return EL_OK;
}

static void hello_state(void *self, el_str provider, el_state_sink *sink) {
    hello *h = self;
    (void)provider;
    char buf[32];
    snprintf(buf, sizeof buf, "activations:%u", atomic_load(&h->activations));
    sink->push_state(sink->ctx, EL_CSTR(buf));
    sink->push_action(sink->ctx, EL_STR("log"));
    sink->push_action(sink->ctx, EL_STR("notify"));
}

static const el_provider descriptor = {
    .abi_version = RELEPHANT_ABI_VERSION,
    .struct_size = sizeof(el_provider),
    .name = "hello_c",
    .name_pretty = "Hello (C)",
    .available = hello_available,
    .create = hello_create,
    .destroy = hello_destroy,
    .icon = hello_icon,
    .hidden = NULL,
    .query = hello_query,
    .activate = hello_activate,
    .state = hello_state,
};

RELEPHANT_EXPORT_PROVIDER(hello_c) {
    return &descriptor;
}
