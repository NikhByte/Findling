#!/bin/sh
# Downloads the text recognition and picture models into src-tauri/models for packaging.
# Usage: scripts/get-models.sh [--meaning]
#   --meaning  also fetch the model for search by meaning, which this version does not use
set -eu
want_meaning=
for arg in "$@"; do
  case "$arg" in
    --meaning) want_meaning=1 ;;
    *) echo "Usage: scripts/get-models.sh [--meaning]" >&2; exit 2 ;;
  esac
done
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

# Meaning model for "kettle finds teapot": BGE small (English), an 8-bit ONNX export, about 35 MB.
# Search by meaning is switched off in this version and the package leaves this model out.
meaning="./meaning"   # the script is already inside the models folder
if [ -n "$want_meaning" ]; then
  mkdir -p "$meaning"
  hub="https://huggingface.co/Xenova/bge-small-en-v1.5/resolve/main"
  curl -fsSL "$hub/onnx/model_quantized.onnx" -o "$meaning/model.onnx"
  curl -fsSL "$hub/tokenizer.json" -o "$meaning/tokenizer.json"
  echo "meaning model: $(du -h "$meaning/model.onnx" | cut -f1)"
elif [ -d "$meaning" ]; then
  echo "Note: src-tauri/models/meaning is left over from before. It is not used or packaged; you can delete it."
fi

# Picture model for "red car finds photos of red cars": CLIP ViT-B/32, 8-bit, about 150 MB. Optional.
# It needs vision.onnx (picture to vector), text.onnx (words to vector) and tokenizer.json.
pictures="./pictures"
mkdir -p "$pictures"
hub="https://huggingface.co/Xenova/clip-vit-base-patch32/resolve/main"
curl -fsSL "$hub/onnx/vision_model_quantized.onnx" -o "$pictures/vision.onnx"
curl -fsSL "$hub/onnx/text_model_quantized.onnx" -o "$pictures/text.onnx"
curl -fsSL "$hub/tokenizer.json" -o "$pictures/tokenizer.json"
echo "picture model: $(du -ch "$pictures"/*.onnx | tail -1 | cut -f1)"
