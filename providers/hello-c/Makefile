CC ?= cc
CFLAGS ?= -O2 -g
CFLAGS += -std=c11 -Wall -Wextra -Werror -fPIC -fvisibility=hidden -I../../include
OUT ?= hello_c.so

$(OUT): hello.c ../../include/elephant/provider.h
	$(CC) $(CFLAGS) -shared hello.c -o $@

clean:
	rm -f $(OUT)

.PHONY: clean
