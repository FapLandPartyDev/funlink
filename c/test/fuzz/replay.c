/* SPDX-License-Identifier: LGPL-3.0-or-later WITH LGPL-3.0-linking-exception */

/*
 * Runs a fuzz harness over files without libFuzzer, so that a corpus can be replayed under
 * MemorySanitizer or Valgrind: `make replay-msan` after `make fuzz`.
 */

#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

int LLVMFuzzerTestOneInput(const uint8_t *data, size_t size);

int main(int argc, char **argv) {
  static uint8_t buffer[1 << 16];
  int i;
  for (i = 1; i < argc; i++) {
    FILE *file = fopen(argv[i], "rb");
    size_t size;
    if (file == NULL) {
      perror(argv[i]);
      return 1;
    }
    size = fread(buffer, 1, sizeof buffer, file);
    fclose(file);
    LLVMFuzzerTestOneInput(buffer, size);
  }
  printf("replayed %d inputs\n", argc - 1);
  return 0;
}
