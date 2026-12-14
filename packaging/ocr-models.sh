#!/usr/bin/env bash
# Put the PP-OCR models that read scanned pages into DEST/ppocr.
# usage: packaging/ocr-models.sh DEST
# Copies them from $PRISM_OCR_MODELS (a folder holding both files) when set, otherwise
# downloads them from RapidOCR's public release. Either way the sha256 must match.
set -euo pipefail
dest=$1/ppocr
base=https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.10.0/onnx/PP-OCRv6
models="det/PP-OCRv6_det_small.onnx:090f04abcd9d9a7498bc4ebf677e4cb9bdce1fe4197ddb7e529f1ef44e1ff94f
rec/PP-OCRv6_rec_small.onnx:6f327246b50388f3c176ae304bd95767ea6dc0c9ae92153ef8cbe210b3c14884"
mkdir -p "$dest"
for m in $models; do
  path=${m%%:*}; sum=${m##*:}; file=$(basename "$path")
  if [ -n "${PRISM_OCR_MODELS:-}" ]; then
    cp "$PRISM_OCR_MODELS/$file" "$dest/$file"
  else
    curl -fsSL --retry 3 -o "$dest/$file" "$base/$path"
  fi
  got=$(sha256sum "$dest/$file" 2>/dev/null || shasum -a 256 "$dest/$file")
  if [ "${got%% *}" != "$sum" ]; then
    rm -f "$dest/$file"
    echo "error: $file has the wrong sha256" >&2
    exit 1
  fi
done
echo "OCR models in $dest"
