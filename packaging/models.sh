#!/usr/bin/env bash
# Put the default document models into DEST/models (docmill's layout), for the offline packages.
# usage: packaging/models.sh DEST
# Copies them from $PRISM_MODELS (a folder with the same layout) when set, otherwise downloads
# them from their pinned source. Either way each file's SHA-256 must match.
# The pins are the same as crates/prism-core/src/docmodels/mod.rs (a test checks they agree).
set -euo pipefail
dest=$1/models
# hub|place in the folder|repository|revision|file in the repository|sha256
models="
ms|ppocr/PP-OCRv6_det_small.onnx|RapidAI/RapidOCR|v3.10.0|onnx/PP-OCRv6/det/PP-OCRv6_det_small.onnx|090f04abcd9d9a7498bc4ebf677e4cb9bdce1fe4197ddb7e529f1ef44e1ff94f
ms|ppocr/PP-OCRv6_rec_small.onnx|RapidAI/RapidOCR|v3.10.0|onnx/PP-OCRv6/rec/PP-OCRv6_rec_small.onnx|6f327246b50388f3c176ae304bd95767ea6dc0c9ae92153ef8cbe210b3c14884
hf|heron/model.safetensors|docling-project/docling-layout-heron|8f39ad3c0b4c58e9c2d2c84a38465abf757272d8|model.safetensors|00333a43451945aaf89db8ca9c0a17e75d1537c17db60fdb91aa95f4c7929e0c
hf|tableformer/fast/tableformer_fast.safetensors|docling-project/docling-models|2199320848bb9a8a519d22e4b528185a4f9a6f64|model_artifacts/tableformer/fast/tableformer_fast.safetensors|3119563aab5a7c96fda4d621119b63fd8806272b86c30936d15507616422f718
"
# Read from stdin: given a path with a backslash (Windows: D:\a\_temp), sha256sum puts a "\" before the sum.
sha256() { { sha256sum < "$1" 2>/dev/null || shasum -a 256 < "$1"; } | cut -d' ' -f1; }
for m in $models; do
  IFS='|' read -r hub place repo rev file sum <<<"$m"
  out=$dest/$place
  mkdir -p "$(dirname "$out")"
  if [ -n "${PRISM_MODELS:-}" ]; then
    rm -f "$out"; install -m 644 "$PRISM_MODELS/$place" "$out"
  else
    case $hub in
      hf) base=${HF_ENDPOINT:-https://huggingface.co} ;;
      ms) base=${PRISM_MODELSCOPE_ENDPOINT:-https://www.modelscope.cn/models} ;;
    esac
    curl -fsSL --retry 3 -A prism -o "$out" "$base/$repo/resolve/$rev/$file"
  fi
  if [ "$(sha256 "$out")" != "$sum" ]; then
    rm -f "$out"
    echo "error: $place has the wrong sha256" >&2
    exit 1
  fi
done
echo "models in $dest"
