# SPDX-License-Identifier: LGPL-3.0-or-later WITH LGPL-3.0-linking-exception
#
# Host builds of the Funlink C core: tests, sanitizers, fuzzers, static analysis and the
# POSIX demo peer. The Arduino library itself needs no build step.
#
#   make test        strict warnings under gcc and clang, then the unit tests
#   make sanitize    unit tests under AddressSanitizer + UndefinedBehaviorSanitizer and MemorySanitizer
#   make fuzz        libFuzzer harnesses, FUZZ_SECONDS each (default 120)
#   make lint        cppcheck and clang-tidy
#   make replay-msan the fuzz corpora under MemorySanitizer
#   make peer        build/funlink-peer, a demo peer on real sockets (Linux)
#   make interop     the demo peer against the TypeScript hub (INTEROP=--real for real ports)
#   make footprint   struct and object sizes

GCC ?= gcc
CLANG ?= clang
CPPCHECK ?= cppcheck
CLANG_TIDY ?= clang-tidy
FUZZ_SECONDS ?= 120

CORE := src/funlink_core.c src/funlink_json.c src/funlink_dns.c
HEADERS := src/funlink_core.h src/funlink_internal.h
STRICT := -std=c99 -Wall -Wextra -Wpedantic -Wconversion -Wshadow -Werror
SANITIZE := -fsanitize=address,undefined -fno-sanitize-recover=all -fno-omit-frame-pointer
FUZZERS := fuzz_beacon fuzz_mdns fuzz_dns_name fuzz_json
BUILD := build

.PHONY: all strict test sanitize fuzz fuzz-build replay-msan lint peer interop footprint clean

all: test

$(BUILD):
	mkdir -p $(BUILD)

# Every core file under both compilers, with and without the mDNS responder.
strict: $(CORE) $(HEADERS) | $(BUILD)
	for cc in $(GCC) $(CLANG); do \
	  for f in $(CORE); do \
	    $$cc $(STRICT) -O2 -c $$f -o $(BUILD)/strict.o || exit 1; \
	    $$cc $(STRICT) -O2 -DFUNLINK_ENABLE_MDNS=0 -c $$f -o $(BUILD)/strict.o || exit 1; \
	  done; \
	done

$(BUILD)/test-gcc: $(CORE) $(HEADERS) test/test_funlink.c | $(BUILD)
	$(GCC) $(STRICT) -O2 -g $(CORE) test/test_funlink.c -o $@

$(BUILD)/test-clang: $(CORE) $(HEADERS) test/test_funlink.c | $(BUILD)
	$(CLANG) $(STRICT) -O2 -g $(CORE) test/test_funlink.c -o $@

test: strict $(BUILD)/test-gcc $(BUILD)/test-clang
	$(BUILD)/test-gcc
	$(BUILD)/test-clang

$(BUILD)/test-asan-gcc: $(CORE) $(HEADERS) test/test_funlink.c | $(BUILD)
	$(GCC) $(STRICT) -O1 -g $(SANITIZE) $(CORE) test/test_funlink.c -o $@

$(BUILD)/test-asan-clang: $(CORE) $(HEADERS) test/test_funlink.c | $(BUILD)
	$(CLANG) $(STRICT) -O1 -g $(SANITIZE) -fsanitize=integer -fno-sanitize=unsigned-integer-overflow,unsigned-shift-base \
	  $(CORE) test/test_funlink.c -o $@

# MemorySanitizer finds reads of uninitialized memory, which ASan does not.
$(BUILD)/test-msan: $(CORE) $(HEADERS) test/test_funlink.c | $(BUILD)
	$(CLANG) $(STRICT) -O1 -g -fsanitize=memory -fsanitize-memory-track-origins -fno-sanitize-recover=all \
	  -fno-omit-frame-pointer $(CORE) test/test_funlink.c -o $@

sanitize: $(BUILD)/test-asan-gcc $(BUILD)/test-asan-clang $(BUILD)/test-msan
	$(BUILD)/test-asan-gcc
	$(BUILD)/test-asan-clang
	$(BUILD)/test-msan

$(BUILD)/%: test/fuzz/%.c $(CORE) $(HEADERS) | $(BUILD)
	$(CLANG) -std=c99 -O1 -g -fsanitize=fuzzer,address,undefined -fno-sanitize-recover=all $(CORE) $< -o $@

fuzz-build: $(addprefix $(BUILD)/,$(FUZZERS))

# Each fuzzer runs from a copy of its seed corpus so that the checked-in seeds stay small.
fuzz: fuzz-build
	for f in $(FUZZERS); do \
	  rm -rf $(BUILD)/corpus-$$f && mkdir -p $(BUILD)/corpus-$$f && cp test/corpus/$$f/* $(BUILD)/corpus-$$f/ ; \
	  $(BUILD)/$$f -max_total_time=$(FUZZ_SECONDS) -max_len=1500 -print_final_stats=1 \
	    $(BUILD)/corpus-$$f > $(BUILD)/$$f.log 2>&1 || { tail -40 $(BUILD)/$$f.log; exit 1; }; \
	  grep -E '^(Done|stat::number_of_executed_units|stat::peak_rss_mb)' $(BUILD)/$$f.log | sed "s/^/$$f: /"; \
	done

# Replays each fuzzer corpus (seeds, or what `make fuzz` found) under MemorySanitizer.
replay-msan: | $(BUILD)
	for f in $(FUZZERS); do \
	  $(CLANG) -std=c99 -O1 -g -fsanitize=memory -fsanitize-memory-track-origins -fno-sanitize-recover=all \
	    $(CORE) test/fuzz/$$f.c test/fuzz/replay.c -o $(BUILD)/$$f-msan || exit 1; \
	  dir=$(BUILD)/corpus-$$f; [ -d $$dir ] || dir=test/corpus/$$f; \
	  find $$dir -type f -print0 | xargs -0 -n 2000 $(BUILD)/$$f-msan | sed "s/^/$$f: /" || exit 1; \
	done

# clang-tidy: bugprone-easily-swappable-parameters is off. It flags every pair of adjacent
# integer parameters, such as (address, port), which the public API needs; the tests pin the order.
lint:
	$(CPPCHECK) --enable=warning,style,portability --std=c99 --error-exitcode=1 --inline-suppr \
	  --check-level=exhaustive -q $(CORE)
	$(CPPCHECK) --enable=warning,style,portability --std=c99 --error-exitcode=1 --inline-suppr \
	  --check-level=exhaustive -q -DFUNLINK_ENABLE_MDNS=0 $(CORE)
	$(CLANG_TIDY) --quiet --warnings-as-errors='*' \
	  --checks='-*,bugprone-*,cert-*,clang-analyzer-*,-bugprone-easily-swappable-parameters' \
	  $(CORE) -- -std=c99 -Isrc

$(BUILD)/funlink-peer: test/posix_peer.c $(CORE) $(HEADERS) | $(BUILD)
	$(GCC) -std=c99 -D_DEFAULT_SOURCE -Wall -Wextra -Werror -O2 -g $(CORE) test/posix_peer.c -o $@

peer: $(BUILD)/funlink-peer

# Against the TypeScript hub in ../typescript (npm run build there first). INTEROP=--real uses
# ports 37420 and 5353 and checks the TXT record with avahi-browse.
interop: $(BUILD)/funlink-peer
	test/interop/run.sh $(INTEROP)

footprint: | $(BUILD)
	$(GCC) -std=c99 -O2 -g test/footprint.c -o $(BUILD)/footprint && $(BUILD)/footprint
	$(GCC) -std=c99 -Os -c $(CORE) && size funlink_core.o funlink_json.o funlink_dns.o; rm -f funlink_*.o

clean:
	rm -rf $(BUILD)
