//! MiaoPic 独立本地推理 Sidecar（`miaopic-ai-worker`）核心库。

#![deny(clippy::all)]

pub mod builtin_vision;
pub mod ocr_pipeline;
pub mod onnx_runtime;
pub mod tokenizer;
pub mod worker_cli;
