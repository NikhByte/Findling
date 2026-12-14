# Third-party components in Findling packages

- **PP-OCRv6 small detection and recognition models**, from the PaddleOCR project
  (https://github.com/PaddlePaddle/PaddleOCR), ONNX conversion by RapidOCR
  (https://github.com/RapidAI/RapidOCR). Apache License 2.0:
  https://www.apache.org/licenses/LICENSE-2.0
- **ONNX Runtime**, Microsoft Corporation, MIT License:
  https://github.com/microsoft/onnxruntime/blob/main/LICENSE
- **Poppler** (`pdftotext`, `pdftoppm`) is not included. It is installed as a system package
  and runs as a separate program.

Rust and JavaScript libraries are listed in `Cargo.lock` and `ui/package-lock.json`.
