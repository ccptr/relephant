# Build & install relephant and its providers.
#
#   make                                    # server + all providers as .so
#   make FEATURES=builtin-desktopapplications   # link desktop apps into the server
#   make FEATURES="builtin-desktopapplications builtin-runner"
#   make install PREFIX=/usr DESTDIR=pkg
#
# The server and the provider .so files are built in separate cargo
# invocations on purpose: building both in one `cargo build` with a
# builtin-* feature would enable the providers' `builtin` feature for the
# .so too (cargo unifies features), and that strips their C entry point.

PREFIX   ?= /usr/local
DESTDIR  ?=
FEATURES ?=
PROFILE  ?= release
CARGO    ?= cargo

TARGET    = target/$(if $(filter dev,$(PROFILE)),debug,$(PROFILE))
PROVIDERS = desktopapplications runner echo ticker
LIBDIR    = $(DESTDIR)$(PREFIX)/lib/relephant

PROFILE_FLAG = $(if $(filter release,$(PROFILE)),--release,--profile $(PROFILE))

all: server providers

server:
	$(CARGO) build $(PROFILE_FLAG) -p relephant $(if $(FEATURES),--features "$(FEATURES)")

providers: server
	$(CARGO) build $(PROFILE_FLAG) $(foreach p,$(PROVIDERS),-p $(p))
	$(MAKE) -C providers/hello-c OUT=$(CURDIR)/$(TARGET)/hello_c.so

test:
	$(CARGO) test --workspace

install: all
	install -Dm755 $(TARGET)/relephant $(DESTDIR)$(PREFIX)/bin/relephant
	install -Dm644 include/relephant/provider.h $(DESTDIR)$(PREFIX)/include/relephant/provider.h
	install -Dm755 $(TARGET)/libdesktopapplications.so $(LIBDIR)/desktopapplications.so
	install -Dm755 $(TARGET)/librunner.so $(LIBDIR)/runner.so
	sed 's|^ExecStart=/usr/bin/|ExecStart=$(PREFIX)/bin/|' packaging/systemd/relephant.service \
		| install -Dm644 /dev/stdin $(DESTDIR)$(PREFIX)/lib/systemd/user/relephant.service

# The test providers are not installed by default.
install-test-providers: all
	install -Dm755 $(TARGET)/libecho.so $(LIBDIR)/echo.so
	install -Dm755 $(TARGET)/libticker.so $(LIBDIR)/ticker.so
	install -Dm755 $(TARGET)/hello_c.so $(LIBDIR)/hello_c.so

clean:
	$(CARGO) clean
	$(MAKE) -C providers/hello-c clean

.PHONY: all server providers test install install-test-providers clean
