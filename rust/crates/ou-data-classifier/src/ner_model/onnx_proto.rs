//! Minimal, 100%-safe zero-dependency ONNX protobuf wire-format reader (`ModelProto`, `GraphProto`,
//! `NodeProto`, `TensorProto`) for loading quantized BERT NER weights.
//!
//! Only the subset of ONNX IR fields needed for weight & graph loading is decoded; unknown fields
//! are skipped cleanly according to protobuf wire types.

use std::collections::HashMap;

/// ONNX `TensorProto.DataType` values used by quantized BERT models.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnnxDataType {
    Float,
    Uint8,
    Int8,
    Int32,
    Int64,
    Other(u64),
}

impl OnnxDataType {
    fn from_code(code: u64) -> Self {
        match code {
            1 => Self::Float,
            2 => Self::Uint8,
            3 => Self::Int8,
            6 => Self::Int32,
            7 => Self::Int64,
            other => Self::Other(other),
        }
    }
}

/// Decoded ONNX `NodeProto` subset (`op_type`, `name`, `input`, `output`).
#[derive(Debug, Clone)]
pub struct OnnxNode {
    pub op_type: String,
    pub name: String,
    pub inputs: Vec<String>,
    pub outputs: Vec<String>,
}

/// Decoded ONNX `TensorProto` payload (either `raw_data` or typed repeated fields).
#[derive(Debug, Clone)]
pub struct OnnxTensor {
    pub name: String,
    pub data_type: OnnxDataType,
    pub dims: Vec<usize>,
    pub raw_data: Vec<u8>,
    pub float_data: Vec<f32>,
    pub int32_data: Vec<i32>,
    pub int64_data: Vec<i64>,
}

impl OnnxTensor {
    /// Total element count (`dims.iter().product()`, or `1` for a scalar `dims = []`).
    pub fn num_elements(&self) -> Result<usize, String> {
        let mut total = 1usize;
        for &d in &self.dims {
            total = total
                .checked_mul(d)
                .ok_or_else(|| format!("ONNX tensor '{}' dimensions overflow usize", self.name))?;
        }
        Ok(total)
    }

    /// Reads this tensor's contents as `Vec<f32>`.
    pub fn to_f32_vec(&self) -> Result<Vec<f32>, String> {
        if self.data_type != OnnxDataType::Float {
            return Err(format!(
                "ONNX tensor '{}' expected FLOAT, got {:?}",
                self.name, self.data_type
            ));
        }
        let expected = self.num_elements()?;
        let values = if !self.raw_data.is_empty() {
            let expected_bytes = expected.checked_mul(4).ok_or_else(|| {
                format!(
                    "ONNX tensor '{}' FLOAT byte length overflows usize",
                    self.name
                )
            })?;
            if self.raw_data.len() != expected_bytes {
                return Err(format!(
                    "ONNX tensor '{}' raw FLOAT length {} != {}",
                    self.name,
                    self.raw_data.len(),
                    expected_bytes
                ));
            }
            self.raw_data
                .as_chunks::<4>()
                .0
                .iter()
                .map(|c| f32::from_le_bytes(*c))
                .collect()
        } else if self.float_data.len() == expected {
            self.float_data.clone()
        } else {
            return Err(format!(
                "ONNX tensor '{}' FLOAT element count {} != {}",
                self.name,
                self.float_data.len(),
                expected
            ));
        };
        Ok(values)
    }

    /// Reads a scalar `f32` tensor.
    pub fn to_f32_scalar(&self) -> Result<f32, String> {
        let vals = self.to_f32_vec()?;
        if vals.len() != 1 {
            return Err(format!(
                "ONNX tensor '{}' expected scalar FLOAT, got {} elements",
                self.name,
                vals.len()
            ));
        }
        Ok(vals[0])
    }

    /// Reads this tensor's contents as `Vec<u8>`.
    pub fn to_u8_vec(&self) -> Result<Vec<u8>, String> {
        if self.data_type != OnnxDataType::Uint8 {
            return Err(format!(
                "ONNX tensor '{}' expected UINT8, got {:?}",
                self.name, self.data_type
            ));
        }
        let expected = self.num_elements()?;
        if !self.raw_data.is_empty() {
            if self.raw_data.len() != expected {
                return Err(format!(
                    "ONNX tensor '{}' raw UINT8 length {} != {}",
                    self.name,
                    self.raw_data.len(),
                    expected
                ));
            }
            Ok(self.raw_data.clone())
        } else if self.int32_data.len() == expected {
            self.int32_data
                .iter()
                .map(|&v| {
                    u8::try_from(v).map_err(|_| {
                        format!("ONNX tensor '{}' UINT8 value {v} out of range", self.name)
                    })
                })
                .collect()
        } else {
            Err(format!(
                "ONNX tensor '{}' UINT8 element count {} != {}",
                self.name,
                self.int32_data.len(),
                expected
            ))
        }
    }

    /// Reads a scalar `u8` tensor.
    pub fn to_u8_scalar(&self) -> Result<u8, String> {
        let vals = self.to_u8_vec()?;
        if vals.len() != 1 {
            return Err(format!(
                "ONNX tensor '{}' expected scalar UINT8, got {} elements",
                self.name,
                vals.len()
            ));
        }
        Ok(vals[0])
    }

    /// Reads this tensor's contents as `Vec<i8>`.
    pub fn to_i8_vec(&self) -> Result<Vec<i8>, String> {
        if self.data_type != OnnxDataType::Int8 {
            return Err(format!(
                "ONNX tensor '{}' expected INT8, got {:?}",
                self.name, self.data_type
            ));
        }
        let expected = self.num_elements()?;
        if !self.raw_data.is_empty() {
            if self.raw_data.len() != expected {
                return Err(format!(
                    "ONNX tensor '{}' raw INT8 length {} != {}",
                    self.name,
                    self.raw_data.len(),
                    expected
                ));
            }
            Ok(self.raw_data.iter().map(|&b| b as i8).collect())
        } else if self.int32_data.len() == expected {
            self.int32_data
                .iter()
                .map(|&v| {
                    i8::try_from(v).map_err(|_| {
                        format!("ONNX tensor '{}' INT8 value {v} out of range", self.name)
                    })
                })
                .collect()
        } else {
            Err(format!(
                "ONNX tensor '{}' INT8 element count {} != {}",
                self.name,
                self.int32_data.len(),
                expected
            ))
        }
    }

    /// Reads a scalar `i8` tensor.
    pub fn to_i8_scalar(&self) -> Result<i8, String> {
        let vals = self.to_i8_vec()?;
        if vals.len() != 1 {
            return Err(format!(
                "ONNX tensor '{}' expected scalar INT8, got {} elements",
                self.name,
                vals.len()
            ));
        }
        Ok(vals[0])
    }
}

/// Decoded ONNX `GraphProto` subset.
#[derive(Debug)]
pub struct OnnxGraph {
    pub nodes: Vec<OnnxNode>,
    pub initializers: HashMap<String, OnnxTensor>,
}

/// Parses an ONNX `ModelProto` binary into its `GraphProto` nodes and initializers.
pub fn parse_onnx_model(bytes: &[u8]) -> Result<OnnxGraph, String> {
    let mut pos = 0usize;
    let mut graph_slice: Option<&[u8]> = None;

    while pos < bytes.len() {
        let (field, wire) = read_tag(bytes, &mut pos)?;
        match (field, wire) {
            (7, 2) => {
                graph_slice = Some(read_bytes(bytes, &mut pos)?);
            }
            _ => skip_field(bytes, &mut pos, wire)?,
        }
    }

    let graph_bytes =
        graph_slice.ok_or_else(|| "ONNX ModelProto contains no GraphProto.".to_string())?;
    parse_graph(graph_bytes)
}

fn parse_graph(bytes: &[u8]) -> Result<OnnxGraph, String> {
    let mut pos = 0usize;
    let mut nodes = Vec::new();
    let mut initializers = HashMap::new();

    while pos < bytes.len() {
        let (field, wire) = read_tag(bytes, &mut pos)?;
        match (field, wire) {
            (1, 2) => {
                let slice = read_bytes(bytes, &mut pos)?;
                nodes.push(parse_node(slice)?);
            }
            (5, 2) => {
                let slice = read_bytes(bytes, &mut pos)?;
                let tensor = parse_tensor(slice)?;
                initializers.insert(tensor.name.clone(), tensor);
            }
            _ => skip_field(bytes, &mut pos, wire)?,
        }
    }

    Ok(OnnxGraph {
        nodes,
        initializers,
    })
}

fn parse_node(bytes: &[u8]) -> Result<OnnxNode, String> {
    let mut pos = 0usize;
    let mut inputs = Vec::new();
    let mut outputs = Vec::new();
    let mut name = String::new();
    let mut op_type = String::new();

    while pos < bytes.len() {
        let (field, wire) = read_tag(bytes, &mut pos)?;
        match (field, wire) {
            (1, 2) => inputs.push(read_string(bytes, &mut pos)?),
            (2, 2) => outputs.push(read_string(bytes, &mut pos)?),
            (3, 2) => name = read_string(bytes, &mut pos)?,
            (4, 2) => op_type = read_string(bytes, &mut pos)?,
            _ => skip_field(bytes, &mut pos, wire)?,
        }
    }

    Ok(OnnxNode {
        op_type,
        name,
        inputs,
        outputs,
    })
}

fn parse_tensor(bytes: &[u8]) -> Result<OnnxTensor, String> {
    let mut pos = 0usize;
    let mut dims = Vec::new();
    let mut data_type = OnnxDataType::Other(0);
    let mut float_data = Vec::new();
    let mut int32_data = Vec::new();
    let mut int64_data = Vec::new();
    let mut name = String::new();
    let mut raw_data = Vec::new();

    while pos < bytes.len() {
        let (field, wire) = read_tag(bytes, &mut pos)?;
        match (field, wire) {
            (1, 0) => {
                let v = read_varint(bytes, &mut pos)?;
                dims.push(
                    usize::try_from(v)
                        .map_err(|_| "ONNX tensor dim overflows usize".to_string())?,
                );
            }
            (1, 2) => {
                let packed = read_bytes(bytes, &mut pos)?;
                let mut p = 0;
                while p < packed.len() {
                    let v = read_varint(packed, &mut p)?;
                    dims.push(
                        usize::try_from(v)
                            .map_err(|_| "ONNX tensor dim overflows usize".to_string())?,
                    );
                }
            }
            (2, 0) => {
                data_type = OnnxDataType::from_code(read_varint(bytes, &mut pos)?);
            }
            (4, 5) => {
                float_data.push(read_f32(bytes, &mut pos)?);
            }
            (4, 2) => {
                let packed = read_bytes(bytes, &mut pos)?;
                if !packed.len().is_multiple_of(4) {
                    return Err("ONNX packed float_data not multiple of 4".to_string());
                }
                for c in packed.as_chunks::<4>().0 {
                    float_data.push(f32::from_le_bytes(*c));
                }
            }
            (5, 0) => {
                int32_data.push(read_varint(bytes, &mut pos)? as i32);
            }
            (5, 2) => {
                let packed = read_bytes(bytes, &mut pos)?;
                let mut p = 0;
                while p < packed.len() {
                    int32_data.push(read_varint(packed, &mut p)? as i32);
                }
            }
            (7, 0) => {
                int64_data.push(read_varint(bytes, &mut pos)? as i64);
            }
            (7, 2) => {
                let packed = read_bytes(bytes, &mut pos)?;
                let mut p = 0;
                while p < packed.len() {
                    int64_data.push(read_varint(packed, &mut p)? as i64);
                }
            }
            (8, 2) => {
                name = read_string(bytes, &mut pos)?;
            }
            (9, 2) => {
                raw_data = read_bytes(bytes, &mut pos)?.to_vec();
            }
            _ => skip_field(bytes, &mut pos, wire)?,
        }
    }

    Ok(OnnxTensor {
        name,
        data_type,
        dims,
        raw_data,
        float_data,
        int32_data,
        int64_data,
    })
}

fn read_varint(bytes: &[u8], pos: &mut usize) -> Result<u64, String> {
    let mut result = 0u64;
    let mut shift = 0u32;
    for _ in 0..10 {
        let &byte = bytes
            .get(*pos)
            .ok_or_else(|| "Unexpected EOF reading protobuf varint".to_string())?;
        *pos += 1;
        result |= u64::from(byte & 0x7f)
            .checked_shl(shift)
            .ok_or_else(|| "Protobuf varint shift overflow".to_string())?;
        if (byte & 0x80) == 0 {
            return Ok(result);
        }
        shift += 7;
    }
    Err("Malformed protobuf varint (>10 bytes)".to_string())
}

fn read_tag(bytes: &[u8], pos: &mut usize) -> Result<(u32, u8), String> {
    let tag = read_varint(bytes, pos)?;
    let field =
        u32::try_from(tag >> 3).map_err(|_| "Protobuf field number overflow".to_string())?;
    let wire = (tag & 7) as u8;
    Ok((field, wire))
}

fn read_bytes<'a>(bytes: &'a [u8], pos: &mut usize) -> Result<&'a [u8], String> {
    let len = usize::try_from(read_varint(bytes, pos)?)
        .map_err(|_| "Protobuf length overflows usize".to_string())?;
    let end = pos
        .checked_add(len)
        .ok_or_else(|| "Protobuf length addition overflow".to_string())?;
    let slice = bytes
        .get(*pos..end)
        .ok_or_else(|| "Unexpected EOF reading protobuf bytes".to_string())?;
    *pos = end;
    Ok(slice)
}

fn read_string(bytes: &[u8], pos: &mut usize) -> Result<String, String> {
    let slice = read_bytes(bytes, pos)?;
    String::from_utf8(slice.to_vec())
        .map_err(|_| "Invalid UTF-8 in protobuf string field".to_string())
}

fn read_f32(bytes: &[u8], pos: &mut usize) -> Result<f32, String> {
    let end = pos
        .checked_add(4)
        .ok_or_else(|| "Protobuf f32 offset overflow".to_string())?;
    let slice = bytes
        .get(*pos..end)
        .ok_or_else(|| "Unexpected EOF reading protobuf fixed32".to_string())?;
    *pos = end;
    Ok(f32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn skip_field(bytes: &[u8], pos: &mut usize, wire: u8) -> Result<(), String> {
    match wire {
        0 => {
            let _ = read_varint(bytes, pos)?;
            Ok(())
        }
        1 => {
            let end = pos
                .checked_add(8)
                .ok_or_else(|| "Protobuf fixed64 offset overflow".to_string())?;
            if end > bytes.len() {
                return Err("Unexpected EOF skipping protobuf fixed64".to_string());
            }
            *pos = end;
            Ok(())
        }
        2 => {
            let _ = read_bytes(bytes, pos)?;
            Ok(())
        }
        5 => {
            let end = pos
                .checked_add(4)
                .ok_or_else(|| "Protobuf fixed32 offset overflow".to_string())?;
            if end > bytes.len() {
                return Err("Unexpected EOF skipping protobuf fixed32".to_string());
            }
            *pos = end;
            Ok(())
        }
        other => Err(format!("Unsupported protobuf wire type {other}")),
    }
}

/// Minimal ONNX protobuf writer for constructing deterministic synthetic test models.
pub mod writer {
    #[cfg(any(test, feature = "testkit"))]
    pub fn push_varint(out: &mut Vec<u8>, mut value: u64) {
        loop {
            let byte = (value & 0x7f) as u8;
            value >>= 7;
            if value == 0 {
                out.push(byte);
                break;
            }
            out.push(byte | 0x80);
        }
    }

    #[cfg(any(test, feature = "testkit"))]
    pub fn push_tag(out: &mut Vec<u8>, field: u32, wire: u8) {
        push_varint(out, (u64::from(field) << 3) | u64::from(wire));
    }

    #[cfg(any(test, feature = "testkit"))]
    pub fn push_bytes_field(out: &mut Vec<u8>, field: u32, data: &[u8]) {
        push_tag(out, field, 2);
        push_varint(out, data.len() as u64);
        out.extend_from_slice(data);
    }

    #[cfg(any(test, feature = "testkit"))]
    pub fn push_str_field(out: &mut Vec<u8>, field: u32, text: &str) {
        push_bytes_field(out, field, text.as_bytes());
    }

    #[cfg(any(test, feature = "testkit"))]
    pub fn encode_node(op_type: &str, name: &str, inputs: &[&str], outputs: &[&str]) -> Vec<u8> {
        let mut buf = Vec::new();
        for inp in inputs {
            push_str_field(&mut buf, 1, inp);
        }
        for outp in outputs {
            push_str_field(&mut buf, 2, outp);
        }
        push_str_field(&mut buf, 3, name);
        push_str_field(&mut buf, 4, op_type);
        buf
    }

    #[cfg(any(test, feature = "testkit"))]
    pub fn encode_f32_tensor(name: &str, dims: &[usize], values: &[f32]) -> Vec<u8> {
        let mut buf = Vec::new();
        for &d in dims {
            push_tag(&mut buf, 1, 0);
            push_varint(&mut buf, d as u64);
        }
        push_tag(&mut buf, 2, 0);
        push_varint(&mut buf, 1); // FLOAT
        push_str_field(&mut buf, 8, name);
        let mut raw = Vec::with_capacity(values.len() * 4);
        for &v in values {
            raw.extend_from_slice(&v.to_le_bytes());
        }
        push_bytes_field(&mut buf, 9, &raw);
        buf
    }

    #[cfg(any(test, feature = "testkit"))]
    pub fn encode_u8_tensor(name: &str, dims: &[usize], values: &[u8]) -> Vec<u8> {
        let mut buf = Vec::new();
        for &d in dims {
            push_tag(&mut buf, 1, 0);
            push_varint(&mut buf, d as u64);
        }
        push_tag(&mut buf, 2, 0);
        push_varint(&mut buf, 2); // UINT8
        push_str_field(&mut buf, 8, name);
        push_bytes_field(&mut buf, 9, values);
        buf
    }

    #[cfg(any(test, feature = "testkit"))]
    pub fn encode_i8_tensor(name: &str, dims: &[usize], values: &[i8]) -> Vec<u8> {
        let mut buf = Vec::new();
        for &d in dims {
            push_tag(&mut buf, 1, 0);
            push_varint(&mut buf, d as u64);
        }
        push_tag(&mut buf, 2, 0);
        push_varint(&mut buf, 3); // INT8
        push_str_field(&mut buf, 8, name);
        let raw: Vec<u8> = values.iter().map(|&v| v as u8).collect();
        push_bytes_field(&mut buf, 9, &raw);
        buf
    }

    #[cfg(any(test, feature = "testkit"))]
    pub fn encode_model(nodes: &[Vec<u8>], initializers: &[Vec<u8>]) -> Vec<u8> {
        let mut graph = Vec::new();
        for n in nodes {
            push_bytes_field(&mut graph, 1, n);
        }
        for t in initializers {
            push_bytes_field(&mut graph, 5, t);
        }
        let mut model = Vec::new();
        push_tag(&mut model, 1, 0);
        push_varint(&mut model, 9); // ir_version = 9
        push_bytes_field(&mut model, 7, &graph);
        model
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_onnx_nodes_and_tensors_and_rejects_malformed_input() -> Result<(), String> {
        let node = writer::encode_node(
            "MatMulInteger",
            "/classifier/MatMul_quant",
            &["a", "b"],
            &["y"],
        );
        let t_f32 = writer::encode_f32_tensor("bias", &[2], &[0.5, -1.25]);
        let t_u8 = writer::encode_u8_tensor("emb", &[2, 2], &[10, 20, 30, 40]);
        let t_i8 = writer::encode_i8_tensor("w", &[2, 2], &[-12, 0, 5, 127]);
        let t_scalar = writer::encode_f32_tensor("scale", &[], &[0.25]);
        let model = writer::encode_model(&[node], &[t_f32, t_u8, t_i8, t_scalar]);

        let graph = parse_onnx_model(&model)?;
        assert_eq!(graph.nodes.len(), 1);
        assert_eq!(graph.nodes[0].op_type, "MatMulInteger");
        assert_eq!(graph.nodes[0].name, "/classifier/MatMul_quant");
        assert_eq!(
            graph
                .initializers
                .get("bias")
                .ok_or("missing bias")?
                .to_f32_vec()?,
            vec![0.5, -1.25]
        );
        assert_eq!(
            graph
                .initializers
                .get("emb")
                .ok_or("missing emb")?
                .to_u8_vec()?,
            vec![10, 20, 30, 40]
        );
        assert_eq!(
            graph
                .initializers
                .get("w")
                .ok_or("missing w")?
                .to_i8_vec()?,
            vec![-12, 0, 5, 127]
        );
        assert_eq!(
            graph
                .initializers
                .get("scale")
                .ok_or("missing scale")?
                .to_f32_scalar()?,
            0.25
        );

        assert!(parse_onnx_model(&[]).is_err());
        assert!(parse_onnx_model(&[0xff, 0xff]).is_err());
        Ok(())
    }

    #[test]
    fn to_f32_vec_rejects_byte_length_overflow_without_panicking() {
        let tensor = OnnxTensor {
            name: "huge_float".to_string(),
            data_type: OnnxDataType::Float,
            dims: vec![usize::MAX / 2, 1],
            raw_data: vec![0u8; 4],
            float_data: Vec::new(),
            int32_data: Vec::new(),
            int64_data: Vec::new(),
        };
        let err = tensor
            .to_f32_vec()
            .err()
            .unwrap_or_else(|| "expected error".to_string());
        assert!(
            err.contains("overflows usize"),
            "expected overflow error, got: {err}"
        );
    }

    #[test]
    fn decodes_all_data_types_and_packed_or_unpacked_tensor_fields() -> Result<(), String> {
        let mut t_float_packed = Vec::new();
        // packed dims: [2, 1]
        let mut packed_dims = Vec::new();
        writer::push_varint(&mut packed_dims, 2);
        writer::push_varint(&mut packed_dims, 1);
        writer::push_bytes_field(&mut t_float_packed, 1, &packed_dims);
        writer::push_tag(&mut t_float_packed, 2, 0);
        writer::push_varint(&mut t_float_packed, 1); // Float
                                                     // packed float_data: [1.5, -2.0]
        let mut packed_floats = Vec::new();
        packed_floats.extend_from_slice(&1.5f32.to_le_bytes());
        packed_floats.extend_from_slice(&(-2.0f32).to_le_bytes());
        writer::push_bytes_field(&mut t_float_packed, 4, &packed_floats);
        writer::push_str_field(&mut t_float_packed, 8, "packed_f");

        let mut t_float_unpacked = Vec::new();
        writer::push_tag(&mut t_float_unpacked, 1, 0);
        writer::push_varint(&mut t_float_unpacked, 1);
        writer::push_tag(&mut t_float_unpacked, 2, 0);
        writer::push_varint(&mut t_float_unpacked, 1); // Float
        writer::push_tag(&mut t_float_unpacked, 4, 5); // unpacked fixed32 float_data
        t_float_unpacked.extend_from_slice(&3.25f32.to_le_bytes());
        writer::push_str_field(&mut t_float_unpacked, 8, "unpacked_f");

        let mut t_u8_int32 = Vec::new();
        writer::push_tag(&mut t_u8_int32, 1, 0);
        writer::push_varint(&mut t_u8_int32, 2);
        writer::push_tag(&mut t_u8_int32, 2, 0);
        writer::push_varint(&mut t_u8_int32, 2); // Uint8
        writer::push_tag(&mut t_u8_int32, 5, 0); // unpacked int32_data
        writer::push_varint(&mut t_u8_int32, 7);
        let mut packed_i32 = Vec::new();
        writer::push_varint(&mut packed_i32, 250);
        writer::push_bytes_field(&mut t_u8_int32, 5, &packed_i32);
        writer::push_str_field(&mut t_u8_int32, 8, "u8_via_i32");

        let mut t_i8_int32 = Vec::new();
        writer::push_tag(&mut t_i8_int32, 1, 0);
        writer::push_varint(&mut t_i8_int32, 2);
        writer::push_tag(&mut t_i8_int32, 2, 0);
        writer::push_varint(&mut t_i8_int32, 3); // Int8
        writer::push_tag(&mut t_i8_int32, 5, 0);
        writer::push_varint(&mut t_i8_int32, (-5i32) as u64);
        writer::push_tag(&mut t_i8_int32, 5, 0);
        writer::push_varint(&mut t_i8_int32, 12);
        writer::push_str_field(&mut t_i8_int32, 8, "i8_via_i32");

        let mut t_i32_and_i64 = Vec::new();
        writer::push_tag(&mut t_i32_and_i64, 2, 0);
        writer::push_varint(&mut t_i32_and_i64, 6); // Int32
        writer::push_tag(&mut t_i32_and_i64, 7, 0); // unpacked int64_data
        writer::push_varint(&mut t_i32_and_i64, 99);
        let mut packed_i64 = Vec::new();
        writer::push_varint(&mut packed_i64, 100);
        writer::push_bytes_field(&mut t_i32_and_i64, 7, &packed_i64);
        // unknown field inside tensor (wire 0, 1, 2, 5)
        writer::push_tag(&mut t_i32_and_i64, 99, 0);
        writer::push_varint(&mut t_i32_and_i64, 1);
        writer::push_tag(&mut t_i32_and_i64, 98, 1);
        t_i32_and_i64.extend_from_slice(&[0u8; 8]);
        writer::push_bytes_field(&mut t_i32_and_i64, 97, b"ignored");
        writer::push_tag(&mut t_i32_and_i64, 96, 5);
        t_i32_and_i64.extend_from_slice(&[0u8; 4]);
        writer::push_str_field(&mut t_i32_and_i64, 8, "i32_meta");

        let mut t_i64 = Vec::new();
        writer::push_tag(&mut t_i64, 2, 0);
        writer::push_varint(&mut t_i64, 7); // Int64
        writer::push_str_field(&mut t_i64, 8, "i64_meta");

        let mut t_other = Vec::new();
        writer::push_tag(&mut t_other, 2, 0);
        writer::push_varint(&mut t_other, 11); // Other(11)
        writer::push_str_field(&mut t_other, 8, "other_meta");

        let t_u8_scalar = writer::encode_u8_tensor("u8_s", &[], &[42]);
        let t_i8_scalar = writer::encode_i8_tensor("i8_s", &[], &[-7]);

        let mut node = writer::encode_node("Add", "add_0", &["x"], &["y"]);
        // unknown field inside node
        writer::push_tag(&mut node, 50, 0);
        writer::push_varint(&mut node, 7);

        let mut graph_bytes = Vec::new();
        writer::push_bytes_field(&mut graph_bytes, 1, &node);
        for t in [
            t_float_packed,
            t_float_unpacked,
            t_u8_int32,
            t_i8_int32,
            t_i32_and_i64,
            t_i64,
            t_other,
            t_u8_scalar,
            t_i8_scalar,
        ] {
            writer::push_bytes_field(&mut graph_bytes, 5, &t);
        }
        // unknown field inside graph
        writer::push_str_field(&mut graph_bytes, 2, "graph_name_ignored");

        let mut model = Vec::new();
        writer::push_tag(&mut model, 1, 0);
        writer::push_varint(&mut model, 9);
        writer::push_bytes_field(&mut model, 7, &graph_bytes);

        let graph = parse_onnx_model(&model)?;
        assert_eq!(graph.nodes.len(), 1);
        assert_eq!(
            graph
                .initializers
                .get("packed_f")
                .ok_or("missing packed_f")?
                .to_f32_vec()?,
            vec![1.5, -2.0]
        );
        assert_eq!(
            graph
                .initializers
                .get("unpacked_f")
                .ok_or("missing unpacked_f")?
                .to_f32_scalar()?,
            3.25
        );
        assert_eq!(
            graph
                .initializers
                .get("u8_via_i32")
                .ok_or("missing u8_via_i32")?
                .to_u8_vec()?,
            vec![7, 250]
        );
        assert_eq!(
            graph
                .initializers
                .get("i8_via_i32")
                .ok_or("missing i8_via_i32")?
                .to_i8_vec()?,
            vec![-5, 12]
        );
        assert_eq!(
            graph
                .initializers
                .get("u8_s")
                .ok_or("missing u8_s")?
                .to_u8_scalar()?,
            42
        );
        assert_eq!(
            graph
                .initializers
                .get("i8_s")
                .ok_or("missing i8_s")?
                .to_i8_scalar()?,
            -7
        );
        let i32_t = graph
            .initializers
            .get("i32_meta")
            .ok_or("missing i32_meta")?;
        assert_eq!(i32_t.data_type, OnnxDataType::Int32);
        assert_eq!(i32_t.int64_data, vec![99, 100]);
        assert_eq!(
            graph
                .initializers
                .get("i64_meta")
                .ok_or("missing i64_meta")?
                .data_type,
            OnnxDataType::Int64
        );
        assert_eq!(
            graph
                .initializers
                .get("other_meta")
                .ok_or("missing other_meta")?
                .data_type,
            OnnxDataType::Other(11)
        );
        Ok(())
    }

    #[test]
    fn tensor_conversion_error_paths_are_rejected_cleanly() {
        let base = OnnxTensor {
            name: "t".to_string(),
            data_type: OnnxDataType::Float,
            dims: vec![2],
            raw_data: Vec::new(),
            float_data: Vec::new(),
            int32_data: Vec::new(),
            int64_data: Vec::new(),
        };

        // num_elements overflow
        let overflow_dims = OnnxTensor {
            dims: vec![usize::MAX, 2],
            ..base.clone()
        };
        assert!(overflow_dims.num_elements().is_err());

        // f32 errors: wrong dtype, wrong raw length, wrong float_data count, non-scalar
        let wrong_dtype = OnnxTensor {
            data_type: OnnxDataType::Uint8,
            ..base.clone()
        };
        assert!(wrong_dtype.to_f32_vec().is_err());
        let bad_raw_f32 = OnnxTensor {
            raw_data: vec![0u8; 4],
            ..base.clone()
        };
        assert!(bad_raw_f32.to_f32_vec().is_err());
        assert!(base.to_f32_vec().is_err());
        let non_scalar_f32 = OnnxTensor {
            float_data: vec![1.0, 2.0],
            ..base.clone()
        };
        assert!(non_scalar_f32.to_f32_scalar().is_err());

        // u8 errors: wrong dtype, wrong raw length, out-of-range int32, wrong count, non-scalar
        assert!(base.to_u8_vec().is_err());
        let u8_bad_raw = OnnxTensor {
            data_type: OnnxDataType::Uint8,
            raw_data: vec![1],
            ..base.clone()
        };
        assert!(u8_bad_raw.to_u8_vec().is_err());
        let u8_oor = OnnxTensor {
            data_type: OnnxDataType::Uint8,
            int32_data: vec![0, 300],
            ..base.clone()
        };
        assert!(u8_oor.to_u8_vec().is_err());
        let u8_bad_count = OnnxTensor {
            data_type: OnnxDataType::Uint8,
            int32_data: vec![1],
            ..base.clone()
        };
        assert!(u8_bad_count.to_u8_vec().is_err());
        let u8_non_scalar = OnnxTensor {
            data_type: OnnxDataType::Uint8,
            raw_data: vec![1, 2],
            ..base.clone()
        };
        assert!(u8_non_scalar.to_u8_scalar().is_err());

        // i8 errors: wrong dtype, wrong raw length, out-of-range int32, wrong count, non-scalar
        assert!(base.to_i8_vec().is_err());
        let i8_bad_raw = OnnxTensor {
            data_type: OnnxDataType::Int8,
            raw_data: vec![1],
            ..base.clone()
        };
        assert!(i8_bad_raw.to_i8_vec().is_err());
        let i8_oor = OnnxTensor {
            data_type: OnnxDataType::Int8,
            int32_data: vec![0, -200],
            ..base.clone()
        };
        assert!(i8_oor.to_i8_vec().is_err());
        let i8_bad_count = OnnxTensor {
            data_type: OnnxDataType::Int8,
            int32_data: vec![1],
            ..base.clone()
        };
        assert!(i8_bad_count.to_i8_vec().is_err());
        let i8_non_scalar = OnnxTensor {
            data_type: OnnxDataType::Int8,
            raw_data: vec![1, 2],
            ..base.clone()
        };
        assert!(i8_non_scalar.to_i8_scalar().is_err());
    }

    #[test]
    fn protobuf_wire_reader_rejects_malformed_and_truncated_inputs() {
        // packed float_data not multiple of 4
        let mut bad_packed_float = Vec::new();
        writer::push_bytes_field(&mut bad_packed_float, 4, &[1, 2, 3]);
        assert!(parse_tensor(&bad_packed_float).is_err());

        // varint > 10 bytes
        let long_varint = [0x80u8; 11];
        let mut pos = 0;
        assert!(read_varint(&long_varint, &mut pos).is_err());

        // field number > u32::MAX in read_tag
        let mut huge_tag = Vec::new();
        writer::push_varint(&mut huge_tag, 1u64 << 36);
        let mut pos = 0;
        assert!(read_tag(&huge_tag, &mut pos).is_err());

        // read_bytes length addition overflow & EOF
        let mut overflow_len = Vec::new();
        writer::push_varint(&mut overflow_len, u64::MAX);
        let mut pos = 0;
        assert!(read_bytes(&overflow_len, &mut pos).is_err());
        let mut eof_len = Vec::new();
        writer::push_varint(&mut eof_len, 100);
        let mut pos = 0;
        assert!(read_bytes(&eof_len, &mut pos).is_err());

        // invalid UTF-8 string
        let mut bad_utf8 = Vec::new();
        writer::push_varint(&mut bad_utf8, 2);
        bad_utf8.extend_from_slice(&[0xff, 0xfe]);
        let mut pos = 0;
        assert!(read_string(&bad_utf8, &mut pos).is_err());

        // read_f32 EOF
        let mut pos = 0;
        assert!(read_f32(&[0, 1, 2], &mut pos).is_err());

        // skip_field EOF on fixed64 (wire 1), fixed32 (wire 5), and unsupported wire type 3
        let mut pos = 0;
        assert!(skip_field(&[0; 4], &mut pos, 1).is_err());
        let mut pos = 0;
        assert!(skip_field(&[0; 2], &mut pos, 5).is_err());
        let mut pos = 0;
        assert!(skip_field(&[], &mut pos, 3).is_err());
    }
}
