use std::collections::HashMap;

use super::{
    SpeechError,
    matmul::HalfMatrix,
    subsample::{Activation, Conv3, Stage, Subsampling},
    tensor::Norm,
};
use crate::math::neural::{Graph, Index, Stored, f16_to_f32};

/// A converted model's tensors by name, located inside its bytes.
pub(super) struct Tensors<'a> {
    bytes: &'a [u8],
    index: &'a Index,
    named: HashMap<&'a str, &'a Stored>,
}

/// The index of a converted model file, refused unless it holds the `kind` asked for.
pub(super) fn index_of(bytes: &[u8], kind: &str, label: &str) -> Result<Index, SpeechError> {
    let index = Graph::index(bytes)?;
    if index.meta("model") != Some(kind) {
        return Err(SpeechError::Model(format!("not a {label} model")));
    }
    Ok(index)
}

impl<'a> Tensors<'a> {
    pub fn new(bytes: &'a [u8], index: &'a Index) -> Result<Self, SpeechError> {
        let names = index
            .meta("tensors")
            .ok_or_else(|| SpeechError::Model("no tensor names".into()))?;
        let named = names
            .split('\n')
            .zip(&index.tensors)
            .filter_map(|(name, stored)| Some((name, stored.as_ref()?)))
            .collect();
        Ok(Self {
            bytes,
            index,
            named,
        })
    }

    pub fn text(&self, key: &str) -> Result<&'a str, SpeechError> {
        self.index
            .meta(key)
            .ok_or_else(|| SpeechError::Model(format!("no {key}")))
    }

    pub fn number<T: std::str::FromStr>(&self, key: &str) -> Result<T, SpeechError> {
        self.text(key)?
            .trim()
            .parse()
            .map_err(|_| SpeechError::Model(format!("{key} is not a number")))
    }

    /// A comma-separated list of numbers.
    pub fn numbers<T: std::str::FromStr>(&self, key: &str) -> Result<Vec<T>, SpeechError> {
        self.text(key)?
            .split(',')
            .map(|value| {
                value
                    .trim()
                    .parse()
                    .map_err(|_| SpeechError::Model(format!("{key} are not numbers")))
            })
            .collect()
    }

    fn stored(&self, name: &str) -> Result<&'a Stored, SpeechError> {
        self.named
            .get(name)
            .copied()
            .ok_or_else(|| SpeechError::Model(format!("no tensor {name}")))
    }

    pub fn half(&self, name: &str) -> Result<HalfMatrix, SpeechError> {
        match self.stored(name)? {
            Stored {
                shape,
                half: true,
                at,
                ..
            } if shape.len() == 2 => Ok(HalfMatrix {
                at: *at,
                depth: shape[0],
                cols: shape[1],
            }),
            _ => Err(SpeechError::Model(format!("{name} is not a half matrix"))),
        }
    }

    pub fn floats(&self, name: &str) -> Result<Vec<f32>, SpeechError> {
        let stored = self.stored(name)?;
        let width = if stored.half { 2 } else { 4 };
        let raw = &self.bytes[stored.at..stored.at + stored.len * width];
        Ok(if stored.half {
            raw.as_chunks::<2>()
                .0
                .iter()
                .map(|pair| f16_to_f32(u16::from_le_bytes([pair[0], pair[1]])))
                .collect()
        } else {
            raw.as_chunks::<4>()
                .0
                .iter()
                .map(|quad| f32::from_le_bytes([quad[0], quad[1], quad[2], quad[3]]))
                .collect()
        })
    }

    /// The tensor if the model has one by that name.
    pub fn optional(&self, name: &str) -> Result<Option<Vec<f32>>, SpeechError> {
        if self.named.contains_key(name) {
            self.floats(name).map(Some)
        } else {
            Ok(None)
        }
    }

    pub fn norm(&self, name: &str) -> Result<Norm, SpeechError> {
        Ok(Norm {
            weight: self.floats(&format!("{name}.weight"))?,
            bias: self.floats(&format!("{name}.bias"))?,
        })
    }

    fn conv3(&self, name: &str) -> Result<Conv3, SpeechError> {
        let weight = self.floats(&format!("{name}.weight"))?;
        let bias = self.floats(&format!("{name}.bias"))?;
        Ok(Conv3::from_channel_major(&weight, bias))
    }

    pub fn subsampling(&self, activation: Activation) -> Result<Subsampling, SpeechError> {
        let first = self.conv3("subsampling.first")?;
        let stages = (0..self.number::<usize>("subsampling_stages")?)
            .map(|stage| {
                Ok(Stage {
                    depthwise: self.conv3(&format!("subsampling.{stage}.depthwise"))?,
                    pointwise: self.half(&format!("subsampling.{stage}.pointwise.weight"))?,
                    pointwise_bias: self.floats(&format!("subsampling.{stage}.pointwise.bias"))?,
                })
            })
            .collect::<Result<_, SpeechError>>()?;
        Ok(Subsampling {
            channels: first.bias.len(),
            first,
            stages,
            linear: self.half("subsampling.linear.weight")?,
            linear_bias: self.floats("subsampling.linear.bias")?,
            activation,
        })
    }
}
