//! Pure-Rust quantized `BertForTokenClassification` inference engine for `model_quantized.onnx`
//! (`openmasq/ner-multilingual`).
//!
//! Executes the exact ONNX graph operators (`Gather` + `DequantizeLinear` UINT8 embeddings,
//! `LayerNormalization`, `DynamicQuantizeLinear` + `MatMulInteger` INT8 linear layers,
//! multi-head self-attention with padding mask, exact `GELU` via `erf`) with `#![forbid(unsafe_code)]`
//! and zero native or external ML runtime dependencies.

#[cfg(any(test, feature = "testkit"))]
use super::decoder::LABELS;
#[cfg(any(test, feature = "testkit"))]
use super::onnx_proto::writer;
use super::onnx_proto::{parse_onnx_model, OnnxGraph, OnnxTensor};
use serde::Deserialize;
use std::collections::HashMap;
use std::path::Path;
use std::time::Instant;

/// Input tensors for one packed batch of token chunks (`ModelBatch`).
#[derive(Debug, Clone)]
pub struct ModelBatch {
    pub input_ids: Vec<i64>,
    pub attention_mask: Vec<i64>,
    pub token_type_ids: Vec<i64>,
    pub rows: usize,
    pub width: usize,
}

/// Output logits and measured execution duration for one batch (`ModelBatchResult`).
#[derive(Debug, Clone)]
pub struct ModelBatchResult {
    /// Row-major `f32` logits of length `rows * width * labels`.
    pub logits: Vec<f32>,
    /// Number of output label classes per piece.
    pub labels: usize,
    /// Pure inference time inside the model (excluding queue wait), in milliseconds.
    pub elapsed_ms: f64,
}

/// Subset of Hugging Face `config.json` read to validate and execute the BERT NER model.
#[derive(Debug, Clone, Deserialize)]
pub struct BertNerConfig {
    pub hidden_size: usize,
    pub intermediate_size: usize,
    pub num_attention_heads: usize,
    pub num_hidden_layers: usize,
    pub vocab_size: usize,
    pub max_position_embeddings: usize,
    pub type_vocab_size: usize,
    #[serde(default = "default_layer_norm_eps")]
    pub layer_norm_eps: f32,
    #[serde(default)]
    pub id2label: HashMap<String, String>,
}

fn default_layer_norm_eps() -> f32 {
    1e-12
}

#[derive(Debug)]
struct QuantizedEmbedding {
    table: Vec<u8>,
    rows: usize,
    dim: usize,
    scale: f32,
    zero_point: i32,
}

impl QuantizedEmbedding {
    fn from_graph(
        graph: &OnnxGraph,
        prefix: &str,
        expected_rows: usize,
        expected_dim: usize,
    ) -> Result<Self, String> {
        let table_t = get_init(graph, &format!("{prefix}.weight_quantized"))?;
        if table_t.dims != [expected_rows, expected_dim] {
            return Err(format!(
                "Embedding '{prefix}' dims {:?} != [{expected_rows}, {expected_dim}]",
                table_t.dims
            ));
        }
        let scale = get_init(graph, &format!("{prefix}.weight_scale"))?.to_f32_scalar()?;
        let zp =
            i32::from(get_init(graph, &format!("{prefix}.weight_zero_point"))?.to_u8_scalar()?);
        Ok(Self {
            table: table_t.to_u8_vec()?,
            rows: expected_rows,
            dim: expected_dim,
            scale,
            zero_point: zp,
        })
    }

    fn add_row(&self, index: usize, dst: &mut [f32]) -> Result<(), String> {
        if index >= self.rows {
            return Err(format!(
                "Embedding index {index} out of bounds (rows={})",
                self.rows
            ));
        }
        let base = index * self.dim;
        let row = &self.table[base..base + self.dim];
        let scale = self.scale;
        let zp = self.zero_point;
        for (d, &q) in dst.iter_mut().zip(row.iter()) {
            *d += (i32::from(q) - zp) as f32 * scale;
        }
        Ok(())
    }
}

#[derive(Debug)]
struct LayerNormParams {
    weight: Vec<f32>,
    bias: Vec<f32>,
    eps: f32,
}

impl LayerNormParams {
    fn from_graph(
        graph: &OnnxGraph,
        prefix: &str,
        hidden: usize,
        eps: f32,
    ) -> Result<Self, String> {
        let weight = get_init(graph, &format!("{prefix}.weight"))?.to_f32_vec()?;
        let bias = get_init(graph, &format!("{prefix}.bias"))?.to_f32_vec()?;
        if weight.len() != hidden || bias.len() != hidden {
            return Err(format!(
                "LayerNorm '{prefix}' length mismatch (expected {hidden})"
            ));
        }
        Ok(Self { weight, bias, eps })
    }

    fn apply_in_place(&self, data: &mut [f32]) {
        let hidden = self.weight.len();
        let inv_n = 1.0 / (hidden as f32);
        for token in data.chunks_exact_mut(hidden) {
            let mut sum = 0.0f32;
            for &v in token.iter() {
                sum += v;
            }
            let mean = sum * inv_n;
            let mut var_sum = 0.0f32;
            for &v in token.iter() {
                let diff = v - mean;
                var_sum += diff * diff;
            }
            let inv_std = 1.0 / (var_sum * inv_n + self.eps).sqrt();
            for ((v, &w), &b) in token
                .iter_mut()
                .zip(self.weight.iter())
                .zip(self.bias.iter())
            {
                *v = (*v - mean) * inv_std * w + b;
            }
        }
    }
}

/// INT8 quantized linear projection (`x @ W + bias`), storing `W` transposed as `[out_dim, in_dim]`
/// for contiguous SIMD-friendly integer dot products.
#[derive(Debug)]
struct QuantizedLinear {
    /// Transposed INT8 weights `[out_dim, in_dim]`.
    weights_t: Vec<i8>,
    /// Precomputed `sum_k w_t[j, k]` for each output channel `j`.
    w_row_sums: Vec<i32>,
    in_dim: usize,
    out_dim: usize,
    scale: f32,
    zero_point: i32,
    bias: Vec<f32>,
}

impl QuantizedLinear {
    fn from_graph(
        graph: &OnnxGraph,
        node_map: &HashMap<&str, (&str, &str)>,
        node_name: &str,
        bias_name: &str,
        in_dim: usize,
        out_dim: usize,
    ) -> Result<Self, String> {
        let &(w_name, zp_name) = node_map
            .get(node_name)
            .ok_or_else(|| format!("ONNX graph missing MatMulInteger node '{node_name}'"))?;
        let scale_name = w_name
            .strip_suffix("_quantized")
            .map(|prefix| format!("{prefix}_scale"))
            .ok_or_else(|| format!("Unexpected quantized weight tensor name '{w_name}'"))?;

        let w_tensor = get_init(graph, w_name)?;
        if w_tensor.dims != [in_dim, out_dim] {
            return Err(format!(
                "Linear '{node_name}' weight dims {:?} != [{in_dim}, {out_dim}]",
                w_tensor.dims
            ));
        }
        let w_raw = w_tensor.to_i8_vec()?;
        let scale = get_init(graph, &scale_name)?.to_f32_scalar()?;
        let zero_point = i32::from(get_init(graph, zp_name)?.to_i8_scalar()?);
        let bias = get_init(graph, bias_name)?.to_f32_vec()?;
        if bias.len() != out_dim {
            return Err(format!(
                "Linear '{node_name}' bias length {} != {out_dim}",
                bias.len()
            ));
        }

        // Transpose [in_dim, out_dim] -> [out_dim, in_dim] and precompute row sums.
        let mut weights_t = vec![0i8; out_dim * in_dim];
        let mut w_row_sums = vec![0i32; out_dim];
        for k in 0..in_dim {
            let src_row = &w_raw[k * out_dim..(k + 1) * out_dim];
            for j in 0..out_dim {
                let w = src_row[j];
                weights_t[j * in_dim + k] = w;
                w_row_sums[j] += i32::from(w);
            }
        }

        Ok(Self {
            weights_t,
            w_row_sums,
            in_dim,
            out_dim,
            scale,
            zero_point,
            bias,
        })
    }

    fn forward_quantized(&self, qx: &QuantizedActivation, out: &mut [f32]) {
        let tokens = qx.tokens;
        let in_dim = self.in_dim;
        let out_dim = self.out_dim;
        let combined_scale = qx.scale * self.scale;
        let x_zp = qx.zero_point;
        let w_zp = self.zero_point;
        let const_zp_term = (in_dim as i32) * x_zp * w_zp;

        // Loop over output channels outside tokens so each weight row (768..3072 B) stays hot in
        // L1 cache across all tokens of the batch instead of streaming the full matrix per token.
        let mut j = 0usize;
        while j + 4 <= out_dim {
            let w0 = &self.weights_t[j * in_dim..(j + 1) * in_dim];
            let w1 = &self.weights_t[(j + 1) * in_dim..(j + 2) * in_dim];
            let w2 = &self.weights_t[(j + 2) * in_dim..(j + 3) * in_dim];
            let w3 = &self.weights_t[(j + 3) * in_dim..(j + 4) * in_dim];
            let (s0, s1, s2, s3) = (
                x_zp * self.w_row_sums[j],
                x_zp * self.w_row_sums[j + 1],
                x_zp * self.w_row_sums[j + 2],
                x_zp * self.w_row_sums[j + 3],
            );
            let (b0, b1, b2, b3) = (
                self.bias[j],
                self.bias[j + 1],
                self.bias[j + 2],
                self.bias[j + 3],
            );

            for t in 0..tokens {
                let x_row = &qx.data[t * in_dim..(t + 1) * in_dim];
                let a0 = dot_u8_i8(x_row, w0);
                let a1 = dot_u8_i8(x_row, w1);
                let a2 = dot_u8_i8(x_row, w2);
                let a3 = dot_u8_i8(x_row, w3);
                let base_corr = const_zp_term - w_zp * qx.row_sums[t];
                let out_base = t * out_dim + j;
                out[out_base] = ((a0 - s0 + base_corr) as f32) * combined_scale + b0;
                out[out_base + 1] = ((a1 - s1 + base_corr) as f32) * combined_scale + b1;
                out[out_base + 2] = ((a2 - s2 + base_corr) as f32) * combined_scale + b2;
                out[out_base + 3] = ((a3 - s3 + base_corr) as f32) * combined_scale + b3;
            }
            j += 4;
        }
        while j < out_dim {
            let w = &self.weights_t[j * in_dim..(j + 1) * in_dim];
            let s = x_zp * self.w_row_sums[j];
            let b = self.bias[j];
            for t in 0..tokens {
                let x_row = &qx.data[t * in_dim..(t + 1) * in_dim];
                let acc = dot_u8_i8(x_row, w);
                let corrected = acc - s - w_zp * qx.row_sums[t] + const_zp_term;
                out[t * out_dim + j] = (corrected as f32) * combined_scale + b;
            }
            j += 1;
        }
    }
}

/// Inner dot product between contiguous `u8` activations and `i8` weights, written cleanly over
/// fixed-size chunks so LLVM auto-vectorizes it with SIMD integer multiply-accumulate while
/// keeping 100% safe Rust.
#[inline]
fn dot_u8_i8(x: &[u8], w: &[i8]) -> i32 {
    let mut acc = 0i32;
    let (x_chunks, x_rem) = x.as_chunks::<16>();
    let (w_chunks, w_rem) = w.as_chunks::<16>();
    for (xc, wc) in x_chunks.iter().zip(w_chunks.iter()) {
        let mut partial = 0i32;
        for i in 0..16 {
            partial += i32::from(xc[i]) * i32::from(wc[i]);
        }
        acc += partial;
    }
    for (&xv, &wv) in x_rem.iter().zip(w_rem.iter()) {
        acc += i32::from(xv) * i32::from(wv);
    }
    acc
}

struct QuantizedActivation {
    data: Vec<u8>,
    row_sums: Vec<i32>,
    tokens: usize,
    scale: f32,
    zero_point: i32,
}

struct AttentionBuffers<'a> {
    q: &'a [f32],
    k: &'a [f32],
    v: &'a [f32],
    scores: &'a mut [f32],
    context: &'a mut [f32],
}

/// ONNX `DynamicQuantizeLinear`: per-tensor dynamic asymmetric UINT8 quantization.
fn dynamic_quantize_linear(x: &[f32], tokens: usize, dim: usize) -> QuantizedActivation {
    let mut min_val = 0.0f32;
    let mut max_val = 0.0f32;
    for &v in x {
        if v < min_val {
            min_val = v;
        }
        if v > max_val {
            max_val = v;
        }
    }
    let range = max_val - min_val;
    let (scale, inv_scale, zp_f, zp) = if range <= 0.0 || !range.is_finite() {
        (1.0f32, 1.0f32, 0.0f32, 0i32)
    } else {
        let s = range / 255.0;
        let inv = 1.0 / s;
        let zf = (-min_val * inv).round_ties_even().clamp(0.0, 255.0);
        (s, inv, zf, zf as i32)
    };

    let mut data = vec![0u8; x.len()];
    let mut row_sums = vec![0i32; tokens];
    for t in 0..tokens {
        let src = &x[t * dim..(t + 1) * dim];
        let dst = &mut data[t * dim..(t + 1) * dim];
        let mut rsum = 0i32;
        for (d, &v) in dst.iter_mut().zip(src.iter()) {
            let q = ((v * inv_scale).round_ties_even() + zp_f).clamp(0.0, 255.0) as u8;
            *d = q;
            rsum += i32::from(q);
        }
        row_sums[t] = rsum;
    }

    QuantizedActivation {
        data,
        row_sums,
        tokens,
        scale,
        zero_point: zp,
    }
}

#[derive(Debug)]
struct BertLayer {
    query: QuantizedLinear,
    key: QuantizedLinear,
    value: QuantizedLinear,
    attn_output: QuantizedLinear,
    attn_norm: LayerNormParams,
    intermediate: QuantizedLinear,
    ffn_output: QuantizedLinear,
    ffn_norm: LayerNormParams,
}

/// Loaded pure-Rust quantized BERT token-classification model.
#[derive(Debug)]
pub struct QuantizedBertNer {
    hidden_size: usize,
    intermediate_size: usize,
    num_attention_heads: usize,
    head_dim: usize,
    num_labels: usize,
    max_position_embeddings: usize,
    word_embeddings: QuantizedEmbedding,
    position_embeddings: QuantizedEmbedding,
    token_type_embeddings: QuantizedEmbedding,
    embed_norm: LayerNormParams,
    layers: Vec<BertLayer>,
    classifier: QuantizedLinear,
}

impl QuantizedBertNer {
    /// Loads `config.json` and `model_quantized.onnx` from `directory`.
    pub fn load_from_dir(directory: &Path) -> Result<Self, String> {
        let config_bytes = std::fs::read(directory.join("config.json"))
            .map_err(|e| format!("Failed reading config.json: {e}"))?;
        let model_bytes = std::fs::read(directory.join("model_quantized.onnx"))
            .map_err(|e| format!("Failed reading model_quantized.onnx: {e}"))?;
        Self::from_bytes(&config_bytes, &model_bytes)
    }

    /// Parses a quantized BERT token-classification model from in-memory `config.json` and ONNX bytes.
    pub fn from_bytes(config_bytes: &[u8], onnx_bytes: &[u8]) -> Result<Self, String> {
        let config: BertNerConfig = serde_json::from_slice(config_bytes)
            .map_err(|e| format!("Invalid BERT config.json: {e}"))?;
        if config.hidden_size == 0
            || config.num_attention_heads == 0
            || !config
                .hidden_size
                .is_multiple_of(config.num_attention_heads)
        {
            return Err("Invalid BERT hidden_size / num_attention_heads".to_string());
        }
        let head_dim = config.hidden_size / config.num_attention_heads;
        let num_labels = config.id2label.len().max(1);

        let graph = parse_onnx_model(onnx_bytes)?;
        let mut matmul_nodes: HashMap<&str, (&str, &str)> = HashMap::new();
        for node in &graph.nodes {
            if node.op_type == "MatMulInteger" && node.inputs.len() >= 4 {
                matmul_nodes.insert(
                    node.name.as_str(),
                    (node.inputs[1].as_str(), node.inputs[3].as_str()),
                );
            }
        }

        let word_embeddings = QuantizedEmbedding::from_graph(
            &graph,
            "bert.embeddings.word_embeddings",
            config.vocab_size,
            config.hidden_size,
        )?;
        let position_embeddings = QuantizedEmbedding::from_graph(
            &graph,
            "bert.embeddings.position_embeddings",
            config.max_position_embeddings,
            config.hidden_size,
        )?;
        let token_type_embeddings = QuantizedEmbedding::from_graph(
            &graph,
            "bert.embeddings.token_type_embeddings",
            config.type_vocab_size,
            config.hidden_size,
        )?;
        let embed_norm = LayerNormParams::from_graph(
            &graph,
            "bert.embeddings.LayerNorm",
            config.hidden_size,
            config.layer_norm_eps,
        )?;

        let mut layers = Vec::with_capacity(config.num_hidden_layers);
        for l in 0..config.num_hidden_layers {
            let query = QuantizedLinear::from_graph(
                &graph,
                &matmul_nodes,
                &format!("/bert/encoder/layer.{l}/attention/self/query/MatMul_quant"),
                &format!("bert.encoder.layer.{l}.attention.self.query.bias"),
                config.hidden_size,
                config.hidden_size,
            )?;
            let key = QuantizedLinear::from_graph(
                &graph,
                &matmul_nodes,
                &format!("/bert/encoder/layer.{l}/attention/self/key/MatMul_quant"),
                &format!("bert.encoder.layer.{l}.attention.self.key.bias"),
                config.hidden_size,
                config.hidden_size,
            )?;
            let value = QuantizedLinear::from_graph(
                &graph,
                &matmul_nodes,
                &format!("/bert/encoder/layer.{l}/attention/self/value/MatMul_quant"),
                &format!("bert.encoder.layer.{l}.attention.self.value.bias"),
                config.hidden_size,
                config.hidden_size,
            )?;
            let attn_output = QuantizedLinear::from_graph(
                &graph,
                &matmul_nodes,
                &format!("/bert/encoder/layer.{l}/attention/output/dense/MatMul_quant"),
                &format!("bert.encoder.layer.{l}.attention.output.dense.bias"),
                config.hidden_size,
                config.hidden_size,
            )?;
            let attn_norm = LayerNormParams::from_graph(
                &graph,
                &format!("bert.encoder.layer.{l}.attention.output.LayerNorm"),
                config.hidden_size,
                config.layer_norm_eps,
            )?;
            let intermediate = QuantizedLinear::from_graph(
                &graph,
                &matmul_nodes,
                &format!("/bert/encoder/layer.{l}/intermediate/dense/MatMul_quant"),
                &format!("bert.encoder.layer.{l}.intermediate.dense.bias"),
                config.hidden_size,
                config.intermediate_size,
            )?;
            let ffn_output = QuantizedLinear::from_graph(
                &graph,
                &matmul_nodes,
                &format!("/bert/encoder/layer.{l}/output/dense/MatMul_quant"),
                &format!("bert.encoder.layer.{l}.output.dense.bias"),
                config.intermediate_size,
                config.hidden_size,
            )?;
            let ffn_norm = LayerNormParams::from_graph(
                &graph,
                &format!("bert.encoder.layer.{l}.output.LayerNorm"),
                config.hidden_size,
                config.layer_norm_eps,
            )?;
            layers.push(BertLayer {
                query,
                key,
                value,
                attn_output,
                attn_norm,
                intermediate,
                ffn_output,
                ffn_norm,
            });
        }

        let classifier = QuantizedLinear::from_graph(
            &graph,
            &matmul_nodes,
            "/classifier/MatMul_quant",
            "classifier.bias",
            config.hidden_size,
            num_labels,
        )?;

        Ok(Self {
            hidden_size: config.hidden_size,
            intermediate_size: config.intermediate_size,
            num_attention_heads: config.num_attention_heads,
            head_dim,
            num_labels,
            max_position_embeddings: config.max_position_embeddings,
            word_embeddings,
            position_embeddings,
            token_type_embeddings,
            embed_norm,
            layers,
            classifier,
        })
    }

    /// Executes one batch forward pass returning `[rows, width, num_labels]` logits.
    pub fn run_batch(&self, batch: &ModelBatch) -> Result<ModelBatchResult, String> {
        let started = Instant::now();
        let total_tokens = batch
            .rows
            .checked_mul(batch.width)
            .ok_or_else(|| "Batch size overflow".to_string())?;
        if batch.input_ids.len() != total_tokens
            || batch.attention_mask.len() != total_tokens
            || batch.token_type_ids.len() != total_tokens
        {
            return Err("Batch tensor lengths do not match rows * width".to_string());
        }
        if batch.width > self.max_position_embeddings {
            return Err(format!(
                "Batch width {} exceeds max_position_embeddings {}",
                batch.width, self.max_position_embeddings
            ));
        }

        let h = self.hidden_size;
        let inter = self.intermediate_size;

        // 1. Embeddings: word + token_type + position -> LayerNorm
        let mut hidden = vec![0.0f32; total_tokens * h];
        for row in 0..batch.rows {
            for pos in 0..batch.width {
                let tok_idx = row * batch.width + pos;
                let word_id = usize::try_from(batch.input_ids[tok_idx])
                    .map_err(|_| "Negative input_id".to_string())?;
                let type_id = usize::try_from(batch.token_type_ids[tok_idx])
                    .map_err(|_| "Negative token_type_id".to_string())?;
                let dst = &mut hidden[tok_idx * h..(tok_idx + 1) * h];
                self.word_embeddings.add_row(word_id, dst)?;
                self.token_type_embeddings.add_row(type_id, dst)?;
                self.position_embeddings.add_row(pos, dst)?;
            }
        }
        self.embed_norm.apply_in_place(&mut hidden);

        // Reusable scratch buffers across layers.
        let mut q = vec![0.0f32; total_tokens * h];
        let mut k = vec![0.0f32; total_tokens * h];
        let mut v = vec![0.0f32; total_tokens * h];
        let mut context = vec![0.0f32; total_tokens * h];
        let mut proj = vec![0.0f32; total_tokens * h];
        let mut ffn_mid = vec![0.0f32; total_tokens * inter];
        let mut scores = vec![0.0f32; batch.width];

        let attn_scale = 1.0 / (self.head_dim as f32).sqrt();

        // 2. Transformer encoder layers.
        for layer in &self.layers {
            let qx_in = dynamic_quantize_linear(&hidden, total_tokens, h);
            layer.query.forward_quantized(&qx_in, &mut q);
            layer.key.forward_quantized(&qx_in, &mut k);
            layer.value.forward_quantized(&qx_in, &mut v);

            // Multi-head scaled dot-product attention.
            let mut attn_bufs = AttentionBuffers {
                q: &q,
                k: &k,
                v: &v,
                scores: &mut scores,
                context: &mut context,
            };
            self.run_attention(
                batch.rows,
                batch.width,
                &batch.attention_mask,
                attn_scale,
                &mut attn_bufs,
            );

            // Attention output dense + residual + LayerNorm.
            let qx_ctx = dynamic_quantize_linear(&context, total_tokens, h);
            layer.attn_output.forward_quantized(&qx_ctx, &mut proj);
            for (dst, &src) in hidden.iter_mut().zip(proj.iter()) {
                *dst += src;
            }
            layer.attn_norm.apply_in_place(&mut hidden);

            // FFN intermediate + exact GELU.
            let qx_mid_in = dynamic_quantize_linear(&hidden, total_tokens, h);
            layer
                .intermediate
                .forward_quantized(&qx_mid_in, &mut ffn_mid);
            for val in &mut ffn_mid {
                *val = gelu_exact(*val);
            }

            // FFN output + residual + LayerNorm.
            let qx_ffn = dynamic_quantize_linear(&ffn_mid, total_tokens, inter);
            layer.ffn_output.forward_quantized(&qx_ffn, &mut proj);
            for (dst, &src) in hidden.iter_mut().zip(proj.iter()) {
                *dst += src;
            }
            layer.ffn_norm.apply_in_place(&mut hidden);
        }

        // 3. Token classification head.
        let mut logits = vec![0.0f32; total_tokens * self.num_labels];
        let qx_cls = dynamic_quantize_linear(&hidden, total_tokens, h);
        self.classifier.forward_quantized(&qx_cls, &mut logits);

        Ok(ModelBatchResult {
            logits,
            labels: self.num_labels,
            elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
        })
    }

    fn run_attention(
        &self,
        rows: usize,
        width: usize,
        attention_mask: &[i64],
        attn_scale: f32,
        bufs: &mut AttentionBuffers<'_>,
    ) {
        let AttentionBuffers {
            q,
            k,
            v,
            scores,
            context,
        } = bufs;
        let h = self.hidden_size;
        let hd = self.head_dim;
        for row in 0..rows {
            let mask_row = &attention_mask[row * width..(row + 1) * width];
            for head in 0..self.num_attention_heads {
                let h_off = head * hd;
                for i in 0..width {
                    let q_base = (row * width + i) * h + h_off;
                    let q_vec = &q[q_base..q_base + hd];

                    let mut max_score = f32::NEG_INFINITY;
                    for j in 0..width {
                        if mask_row[j] == 0 {
                            scores[j] = f32::NEG_INFINITY;
                        } else {
                            let k_base = (row * width + j) * h + h_off;
                            let k_vec = &k[k_base..k_base + hd];
                            let mut dot = 0.0f32;
                            for (&qv, &kv) in q_vec.iter().zip(k_vec.iter()) {
                                dot += qv * kv;
                            }
                            let s = dot * attn_scale;
                            scores[j] = s;
                            if s > max_score {
                                max_score = s;
                            }
                        }
                    }

                    let out_vec = &mut context[q_base..q_base + hd];
                    out_vec.fill(0.0);
                    if !max_score.is_finite() {
                        continue;
                    }
                    let mut exp_sum = 0.0f32;
                    for s in scores.iter_mut() {
                        if s.is_finite() {
                            let e = (*s - max_score).exp();
                            *s = e;
                            exp_sum += e;
                        } else {
                            *s = 0.0;
                        }
                    }
                    if exp_sum <= 0.0 {
                        continue;
                    }
                    let inv_sum = 1.0 / exp_sum;
                    for (j, &prob_raw) in scores.iter().enumerate() {
                        let prob = prob_raw * inv_sum;
                        if prob == 0.0 {
                            continue;
                        }
                        let v_base = (row * width + j) * h + h_off;
                        let v_vec = &v[v_base..v_base + hd];
                        for (dst, &vv) in out_vec.iter_mut().zip(v_vec.iter()) {
                            *dst += prob * vv;
                        }
                    }
                }
            }
        }
    }
}

fn get_init<'a>(graph: &'a OnnxGraph, name: &str) -> Result<&'a OnnxTensor, String> {
    graph
        .initializers
        .get(name)
        .ok_or_else(|| format!("ONNX graph missing initializer '{name}'"))
}

/// Exact Gaussian Error Linear Unit: `0.5 * x * (1 + erf(x / sqrt(2)))`.
fn gelu_exact(x: f32) -> f32 {
    const INV_SQRT_2: f32 = std::f32::consts::FRAC_1_SQRT_2;
    0.5 * x * (1.0 + erf_approx(x * INV_SQRT_2))
}

/// Abramowitz & Stegun 7.1.26 approximation to `erf(x)` (max absolute error `< 1.5e-7`).
fn erf_approx(x: f32) -> f32 {
    let sign = if x < 0.0 { -1.0 } else { 1.0 };
    let a = x.abs();
    let t = 1.0 / (1.0 + 0.327_591_1 * a);
    let poly = t
        * (0.254_829_6
            + t * (-0.284_496_72 + t * (1.421_413_8 + t * (-1.453_152 + t * 1.061_405_4))));
    sign * (1.0 - poly * (-a * a).exp())
}

/// Builds a valid, self-contained synthetic 1-layer quantized BERT ONNX model (`config.json` +
/// `model_quantized.onnx` + `vocab.txt`) for deterministic end-to-end tests without external
/// downloads.
///
/// The synthetic model maps configured vocabulary pieces directly to predictable BIO logits:
/// - `b_per_tokens` -> high `B-PER` logit
/// - `i_per_tokens` -> high `I-PER` logit
/// - `b_loc_tokens` -> high `B-LOC` logit
/// - `i_loc_tokens` -> high `I-LOC` logit
/// - everything else -> high `O` logit
#[cfg(any(test, feature = "testkit"))]
pub fn build_synthetic_test_model_files(
    vocab: &[&str],
    b_per_tokens: &[&str],
    i_per_tokens: &[&str],
    b_loc_tokens: &[&str],
    i_loc_tokens: &[&str],
) -> (Vec<u8>, Vec<u8>, String) {
    // Tiny hidden_size = 8 (2 heads of 4), intermediate_size = 8, 1 layer, 9 labels.
    // Embedding channels encode the desired class cleanly so the identity residual path +
    // classifier head predict exact deterministic BIO labels!
    let hidden = 8usize;
    let inter = 8usize;
    let num_labels = LABELS.len();
    let max_pos = 32usize;
    let type_vocab = 2usize;
    let vocab_size = vocab.len();

    let id2label: serde_json::Map<String, serde_json::Value> = LABELS
        .iter()
        .enumerate()
        .map(|(i, l)| (i.to_string(), serde_json::Value::String((*l).to_string())))
        .collect();
    let config = serde_json::json!({
        "architectures": ["BertForTokenClassification"],
        "model_type": "bert",
        "hidden_size": hidden,
        "intermediate_size": inter,
        "num_attention_heads": 2,
        "num_hidden_layers": 1,
        "vocab_size": vocab_size,
        "max_position_embeddings": max_pos,
        "type_vocab_size": type_vocab,
        "layer_norm_eps": 1e-12,
        "id2label": id2label,
    });
    let config_bytes = serde_json::to_vec(&config).unwrap_or_default();

    // Word embeddings (UINT8, zp=128, scale=0.1):
    // Class encoding across 8 hidden dimensions (mean=0 so LayerNorm keeps exact sign!):
    // - O     : [+1, -1, 0, 0, 0, 0, 0, 0] -> q=[138, 118, 128, ...]
    // - B-PER : [0, 0, +1, -1, 0, 0, 0, 0]
    // - I-PER : [0, 0, 0, 0, +1, -1, 0, 0]
    // - B-LOC : [0, 0, 0, 0, 0, 0, +1, -1]
    // - I-LOC : [-1, 0, 0, 0, 0, 0, 0, +1]
    let mut word_emb = vec![128u8; vocab_size * hidden];
    for (idx, &piece) in vocab.iter().enumerate() {
        let base = idx * hidden;
        if b_per_tokens.contains(&piece) {
            word_emb[base + 2] = 228;
            word_emb[base + 3] = 28;
        } else if i_per_tokens.contains(&piece) {
            word_emb[base + 4] = 228;
            word_emb[base + 5] = 28;
        } else if b_loc_tokens.contains(&piece) {
            word_emb[base + 6] = 228;
            word_emb[base + 7] = 28;
        } else if i_loc_tokens.contains(&piece) {
            word_emb[base] = 28;
            word_emb[base + 7] = 228;
        } else {
            word_emb[base] = 228;
            word_emb[base + 1] = 28;
        }
    }

    let pos_emb = vec![128u8; max_pos * hidden];
    let type_emb = vec![128u8; type_vocab * hidden];

    let mut nodes = Vec::new();
    let mut inits = vec![
        writer::encode_u8_tensor(
            "bert.embeddings.word_embeddings.weight_quantized",
            &[vocab_size, hidden],
            &word_emb,
        ),
        writer::encode_f32_tensor("bert.embeddings.word_embeddings.weight_scale", &[], &[0.1]),
        writer::encode_u8_tensor(
            "bert.embeddings.word_embeddings.weight_zero_point",
            &[],
            &[128],
        ),
        writer::encode_u8_tensor(
            "bert.embeddings.position_embeddings.weight_quantized",
            &[max_pos, hidden],
            &pos_emb,
        ),
        writer::encode_f32_tensor(
            "bert.embeddings.position_embeddings.weight_scale",
            &[],
            &[0.1],
        ),
        writer::encode_u8_tensor(
            "bert.embeddings.position_embeddings.weight_zero_point",
            &[],
            &[128],
        ),
        writer::encode_u8_tensor(
            "bert.embeddings.token_type_embeddings.weight_quantized",
            &[type_vocab, hidden],
            &type_emb,
        ),
        writer::encode_f32_tensor(
            "bert.embeddings.token_type_embeddings.weight_scale",
            &[],
            &[0.1],
        ),
        writer::encode_u8_tensor(
            "bert.embeddings.token_type_embeddings.weight_zero_point",
            &[],
            &[128],
        ),
        writer::encode_f32_tensor(
            "bert.embeddings.LayerNorm.weight",
            &[hidden],
            &vec![1.0; hidden],
        ),
        writer::encode_f32_tensor(
            "bert.embeddings.LayerNorm.bias",
            &[hidden],
            &vec![0.0; hidden],
        ),
    ];

    // Layer 0 linears: zero weights so residual connections preserve exact token embeddings!
    let zero_linears: [(&str, &str, &str, usize, usize); 6] = [
        (
            "/bert/encoder/layer.0/attention/self/query/MatMul_quant",
            "w_q",
            "bert.encoder.layer.0.attention.self.query.bias",
            hidden,
            hidden,
        ),
        (
            "/bert/encoder/layer.0/attention/self/key/MatMul_quant",
            "w_k",
            "bert.encoder.layer.0.attention.self.key.bias",
            hidden,
            hidden,
        ),
        (
            "/bert/encoder/layer.0/attention/self/value/MatMul_quant",
            "w_v",
            "bert.encoder.layer.0.attention.self.value.bias",
            hidden,
            hidden,
        ),
        (
            "/bert/encoder/layer.0/attention/output/dense/MatMul_quant",
            "w_ao",
            "bert.encoder.layer.0.attention.output.dense.bias",
            hidden,
            hidden,
        ),
        (
            "/bert/encoder/layer.0/intermediate/dense/MatMul_quant",
            "w_int",
            "bert.encoder.layer.0.intermediate.dense.bias",
            hidden,
            inter,
        ),
        (
            "/bert/encoder/layer.0/output/dense/MatMul_quant",
            "w_ffn",
            "bert.encoder.layer.0.output.dense.bias",
            inter,
            hidden,
        ),
    ];
    for (node_name, w_base, bias_name, in_d, out_d) in zero_linears {
        let w_q = format!("{w_base}_quantized");
        let w_zp = format!("{w_base}_zero_point");
        let w_sc = format!("{w_base}_scale");
        nodes.push(writer::encode_node(
            "MatMulInteger",
            node_name,
            &["x_q", &w_q, "x_zp", &w_zp],
            &["y_q"],
        ));
        inits.push(writer::encode_i8_tensor(
            &w_q,
            &[in_d, out_d],
            &vec![0i8; in_d * out_d],
        ));
        inits.push(writer::encode_i8_tensor(&w_zp, &[], &[0]));
        inits.push(writer::encode_f32_tensor(&w_sc, &[], &[0.01]));
        inits.push(writer::encode_f32_tensor(
            bias_name,
            &[out_d],
            &vec![0.0; out_d],
        ));
    }
    inits.push(writer::encode_f32_tensor(
        "bert.encoder.layer.0.attention.output.LayerNorm.weight",
        &[hidden],
        &vec![1.0; hidden],
    ));
    inits.push(writer::encode_f32_tensor(
        "bert.encoder.layer.0.attention.output.LayerNorm.bias",
        &[hidden],
        &vec![0.0; hidden],
    ));
    inits.push(writer::encode_f32_tensor(
        "bert.encoder.layer.0.output.LayerNorm.weight",
        &[hidden],
        &vec![1.0; hidden],
    ));
    inits.push(writer::encode_f32_tensor(
        "bert.encoder.layer.0.output.LayerNorm.bias",
        &[hidden],
        &vec![0.0; hidden],
    ));

    // Classifier head [hidden=8, num_labels=9] mapping encoded channels -> BIO logits:
    // Label indices: 0=O, 3=B-PER, 4=I-PER, 7=B-LOC, 8=I-LOC
    let mut cls_w = vec![0i8; hidden * num_labels];
    let set_cls = |weights: &mut [i8], dim: usize, label: usize, val: i8| {
        weights[dim * num_labels + label] = val;
    };
    set_cls(&mut cls_w, 0, 0, 60); // +h0 -> O
    set_cls(&mut cls_w, 1, 0, -60); // -h1 -> O
    set_cls(&mut cls_w, 2, 3, 60); // +h2 -> B-PER
    set_cls(&mut cls_w, 3, 3, -60); // -h3 -> B-PER
    set_cls(&mut cls_w, 4, 4, 60); // +h4 -> I-PER
    set_cls(&mut cls_w, 5, 4, -60); // -h5 -> I-PER
    set_cls(&mut cls_w, 6, 7, 60); // +h6 -> B-LOC
    set_cls(&mut cls_w, 7, 7, -60); // -h7 -> B-LOC
    set_cls(&mut cls_w, 0, 8, -60); // -h0 -> I-LOC
    set_cls(&mut cls_w, 7, 8, 60); // +h7 -> I-LOC

    nodes.push(writer::encode_node(
        "MatMulInteger",
        "/classifier/MatMul_quant",
        &["x_q", "w_cls_quantized", "x_zp", "w_cls_zero_point"],
        &["logits_q"],
    ));
    inits.push(writer::encode_i8_tensor(
        "w_cls_quantized",
        &[hidden, num_labels],
        &cls_w,
    ));
    inits.push(writer::encode_i8_tensor("w_cls_zero_point", &[], &[0]));
    inits.push(writer::encode_f32_tensor("w_cls_scale", &[], &[0.05]));
    inits.push(writer::encode_f32_tensor(
        "classifier.bias",
        &[num_labels],
        &vec![0.0; num_labels],
    ));

    let onnx_bytes = writer::encode_model(&nodes, &inits);
    let vocab_text = format!("{}\n", vocab.join("\n"));
    (config_bytes, onnx_bytes, vocab_text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ner_model::budget::{BudgetScope, ModelBudget};
    use crate::ner_model::decoder::{decode_entities, softmax_rows};
    use crate::ner_model::recognizer::{
        close_name_address_recognizer, get_name_address_recognizer, LoadOptions,
        RecognizerAvailability,
    };
    use crate::ner_model::wordpiece::WordPieceTokenizer;
    use crate::recognized_entity::RecognizedDataType;

    #[test]
    fn synthetic_quantized_bert_predicts_person_names_and_street_addresses() -> Result<(), String> {
        let vocab = [
            "[PAD]", "[UNK]", "[CLS]", "[SEP]", "[MASK]", "Refund", "for", "Maria", "Gonzalez",
            ",", "14", "Calle", "Mayor", "Madrid",
        ];
        let (cfg, onnx, vocab_text) = build_synthetic_test_model_files(
            &vocab,
            &["Maria"],
            &["Gonzalez"],
            &["Calle"],
            &["Mayor"],
        );
        let model = QuantizedBertNer::from_bytes(&cfg, &onnx)?;
        let tokenizer = WordPieceTokenizer::from_vocab_text(&vocab_text)?;

        let text = "Refund for Maria Gonzalez, 14 Calle Mayor, Madrid";
        let tokens = tokenizer.tokenize(text);
        let width = tokens.len() + 2;
        let mut input_ids = vec![i64::from(tokenizer.pad_id); width];
        let mut mask = vec![0i64; width];
        input_ids[0] = i64::from(tokenizer.cls_id);
        mask[0] = 1;
        for (i, tok) in tokens.iter().enumerate() {
            input_ids[i + 1] = i64::from(tok.id);
            mask[i + 1] = 1;
        }
        input_ids[tokens.len() + 1] = i64::from(tokenizer.sep_id);
        mask[tokens.len() + 1] = 1;

        let mut res = model.run_batch(&ModelBatch {
            input_ids,
            attention_mask: mask,
            token_type_ids: vec![0; width],
            rows: 1,
            width,
        })?;
        assert_eq!(res.labels, 9);
        softmax_rows(&mut res.logits, 9);
        let piece_probs = &res.logits[9..(tokens.len() + 1) * 9];
        let entities = decode_entities(text, &tokens, piece_probs);
        let units: Vec<u16> = text.encode_utf16().collect();
        let summary: Vec<(RecognizedDataType, String)> = entities
            .iter()
            .map(|e| {
                (
                    e.data_type,
                    String::from_utf16_lossy(&units[e.start..e.end]),
                )
            })
            .collect();
        assert_eq!(
            summary,
            vec![
                (RecognizedDataType::PersonName, "Maria Gonzalez".to_string()),
                (
                    RecognizedDataType::PostalAddress,
                    "14 Calle Mayor".to_string()
                ),
            ]
        );
        Ok(())
    }

    #[test]
    fn gelu_exact_matches_known_values() {
        assert!((gelu_exact(0.0) - 0.0).abs() < 1e-6);
        assert!((gelu_exact(1.0) - 0.841_344_7).abs() < 1e-5);
        assert!((gelu_exact(-1.0) - (-0.158_655_26)).abs() < 1e-5);
        assert!((gelu_exact(3.0) - 2.995_950_2).abs() < 1e-5);
    }

    /// Opt-in validation against a real local copy of the pinned `openmasq/ner-multilingual`
    /// directory (`OU_TEST_REAL_NER_MODEL_DIR`) and optionally Node's `WordPieceReference.json`
    /// (`OU_TEST_WORDPIECE_REF_JSON`).
    #[test]
    #[ignore]
    fn real_pinned_model_matches_wordpiece_reference_and_detects_names_and_addresses(
    ) -> Result<(), String> {
        let dir = std::env::var("OU_TEST_REAL_NER_MODEL_DIR")
            .map_err(|_| "set OU_TEST_REAL_NER_MODEL_DIR to run this test".to_string())?;

        // 1. Optional 100% WordPiece reference parity check against HuggingFace tokenizers 0.23.3.
        if let Ok(ref_path) = std::env::var("OU_TEST_WORDPIECE_REF_JSON") {
            let vocab_text = std::fs::read_to_string(Path::new(&dir).join("vocab.txt"))
                .map_err(|e| e.to_string())?;
            let tokenizer = WordPieceTokenizer::from_vocab_text(&vocab_text)?;
            let raw = std::fs::read_to_string(&ref_path).map_err(|e| e.to_string())?;
            let parsed: serde_json::Value =
                serde_json::from_str(&raw).map_err(|e| e.to_string())?;
            let cases = parsed["cases"]
                .as_array()
                .ok_or_else(|| "missing cases array".to_string())?;
            for case in cases {
                let text = case["text"].as_str().unwrap_or_default();
                let expected_ids: Vec<u32> = case["ids"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_u64().map(|n| n as u32))
                    .collect();
                let expected_offsets: Vec<(usize, usize)> = case["offsets"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|pair| {
                        let arr = pair.as_array()?;
                        Some((
                            arr.first()?.as_u64()? as usize,
                            arr.get(1)?.as_u64()? as usize,
                        ))
                    })
                    .collect();
                let got = tokenizer.tokenize(text);
                let got_ids: Vec<u32> = got.iter().map(|t| t.id).collect();
                let got_offsets: Vec<(usize, usize)> =
                    got.iter().map(|t| (t.start, t.end)).collect();
                assert_eq!(got_ids, expected_ids, "WordPiece id mismatch on: {text:?}");
                assert_eq!(
                    got_offsets, expected_offsets,
                    "WordPiece offset mismatch on: {text:?}"
                );
            }
            eprintln!(
                "WordPieceReference parity: {}/{} cases 100% exact!",
                cases.len(),
                cases.len()
            );
        }

        // 2. Full pinned manifest verification + real ONNX load + real inference!
        close_name_address_recognizer();
        let recognizer = match get_name_address_recognizer(LoadOptions {
            directory: Some(dir),
            idle_release: None,
        }) {
            RecognizerAvailability::Available(r) => r,
            RecognizerAvailability::Unavailable { reason } => {
                return Err(format!("real model unavailable: {reason}"));
            }
        };

        let samples = vec![
            "Refund approved for Maria Gonzalez, 14 Calle Mayor, Madrid".to_string(),
            "Please deliver the order for Hans Mueller to Hauptstrasse 42, Berlin.".to_string(),
            "Contact Jean-Luc Picard at 221B Baker Street, London regarding invoice 9941."
                .to_string(),
            "Server restarted on node-04 after memory threshold crossed 85%.".to_string(),
        ];
        let budget = ModelBudget::for_scope(BudgetScope::Content).for_store("real");
        let found = recognizer.recognize(&samples, &budget)?;
        eprintln!(
            "Real pinned model inference on {} sentences: {:.1} ms total",
            samples.len(),
            budget.spent_ms()
        );
        for s in &samples {
            let units: Vec<u16> = s.encode_utf16().collect();
            let desc: Vec<String> = found
                .get(s)
                .into_iter()
                .flatten()
                .map(|e| {
                    format!(
                        "{}: {} ({:.3})",
                        e.data_type.id(),
                        String::from_utf16_lossy(&units[e.start..e.end]),
                        e.score
                    )
                })
                .collect();
            eprintln!("  {s}\n    => {desc:?}");
        }

        let first = &samples[0];
        let units: Vec<u16> = first.encode_utf16().collect();
        let first_summary: Vec<String> = found
            .get(first)
            .into_iter()
            .flatten()
            .map(|e| {
                format!(
                    "{}: {}",
                    e.data_type.id(),
                    String::from_utf16_lossy(&units[e.start..e.end])
                )
            })
            .collect();
        assert_eq!(
            first_summary,
            vec![
                "person-name: Maria Gonzalez",
                "postal-address: 14 Calle Mayor",
            ]
        );
        assert!(found.get(&samples[3]).is_some_and(Vec::is_empty));
        close_name_address_recognizer();
        Ok(())
    }
}
