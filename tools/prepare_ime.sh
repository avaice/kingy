#!/bin/bash
set -e
cd "$(dirname "$0")/.."
mkdir -p build
if [ "${1:-}" != check ] && { [ ! -f build/sentdict.bin ] || [ ! -f build/ime-licenses.txt ] || [ assets/ime/LICENSE.txt -nt build/ime-licenses.txt ] || [ tools/bake_sentence_dict.py -nt build/sentdict.bin ] || [ tools/bake_dict.py -nt build/sentdict.bin ]; }; then
    python3 -B tools/bake_sentence_dict.py build/mozc-2b9916 build/sentdict.bin build/ime-licenses.txt
fi
if [ ! -f build/lm.bin ] || [ assets/ime/lm.bin -nt build/lm.bin ] || [ tools/bake_lm.py -nt build/lm.bin ]; then
    python3 -B tools/bake_lm.py assets/ime/lm.bin build/lm.bin
fi
