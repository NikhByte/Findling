#!/bin/sh
# Downloads the text recognition models into src-tauri/models for packaging.
set -eu
dir="$(dirname "$0")/../src-tauri/models"
base="https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.10.0/onnx/PP-OCRv6"
mkdir -p "$dir"
curl -fsSL "$base/det/PP-OCRv6_det_small.onnx" -o "$dir/det.onnx"
curl -fsSL "$base/rec/PP-OCRv6_rec_small.onnx" -o "$dir/rec.onnx"
# The character list is stored inside the recognition model.
python3 - "$dir" <<'PY'
import sys
d = sys.argv[1]
data = open(d + "/rec.onnx", "rb").read()

def varint(i):
    value = shift = 0
    while True:
        byte = data[i]
        value |= (byte & 0x7F) << shift
        i, shift = i + 1, shift + 7
        if byte < 0x80:
            return value, i

# Metadata entry: key "character" (field 1), then the list (field 2).
start = data.index(b"\x0a\x09character\x12") + 12
length, start = varint(start)
chars = data[start:start + length].decode().splitlines()
open(d + "/dict.txt", "w").write("\n".join(chars) + "\n \n")
PY
cd "$dir"
sha256sum -c <<'SUMS'
090f04abcd9d9a7498bc4ebf677e4cb9bdce1fe4197ddb7e529f1ef44e1ff94f  det.onnx
6f327246b50388f3c176ae304bd95767ea6dc0c9ae92153ef8cbe210b3c14884  rec.onnx
SUMS
