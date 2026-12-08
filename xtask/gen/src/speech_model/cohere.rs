//! Cohere Transcribe 2: the encoder, the decoder and its prompt tokens, its timing heads left out.

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use sdrmm_dsp::math::neural::Graph;
use sdrmm_wire::SpeechModel;
use serde_json::Value as Json;

use super::{
    Checkpoint, Layout, Origin, depthwise, json, linear, number, subsampling, transposed, vocab,
};
use crate::fetch::pinned;

const MODEL_TYPE: &str = "cohere_asr_v2";
const FILES: [&str; 5] = [
    "model.safetensors",
    "config.json",
    "processor_config.json",
    "tokenizer.json",
    "generation_config.json",
];
/// Parts of the checkpoint the app does not run: the word timing heads and the training front end.
const UNUSED: [&str; 2] = ["aux_ctc.", "preprocessor."];
const DECODER: &str = "transf_decoder._decoder.";

/// The pinned revision and each file's SHA-256, in [`FILES`] order.
fn release(model: SpeechModel) -> Result<(&'static str, [&'static str; 5])> {
    Ok(match model {
        SpeechModel::CohereTranscribe2Nano => (
            "https://huggingface.co/CohereLabs/cohere-transcribe-2.0-nano/resolve/5c711e69110b7a9759876fe2e1ad4d831ab7bdc8",
            [
                "4b59b6cec716eb988ac7e2e519293d42c5ddd6c615f58914849508f6d2bedc14",
                "257e3681520efc671c34dc065cb04efdb93cb0688ace7654ea2662e5ee506d95",
                "c6b8badb39b4621af0348edf9c2fca088ff178d8b6e664933c5023ced493b773",
                "e1d0e811976d86979b8d4320d26b52c626b45588b1d9bb39846613bdb054fee5",
                "66f1c7bee7c16a0ec29b660a9c178693aa3aebc527b5b49491eae5485f947bf4",
            ],
        ),
        SpeechModel::CohereTranscribe2 => (
            "https://huggingface.co/CohereLabs/cohere-transcribe-2.0/resolve/48365bd792a8542f8a833ee468c261106a9dc80d",
            [
                "fa297096a0ca09110b7d21c89a8987ed5e8bfbd377809221dd45f0da11319e30",
                "ef82fbeab78cb16d616784ca68a0b718c1fefde75bb22de1703fb7a9fa006a68",
                "c6b8badb39b4621af0348edf9c2fca088ff178d8b6e664933c5023ced493b773",
                "e1d0e811976d86979b8d4320d26b52c626b45588b1d9bb39846613bdb054fee5",
                "66f1c7bee7c16a0ec29b660a9c178693aa3aebc527b5b49491eae5485f947bf4",
            ],
        ),
        other => anyhow::bail!("{} is not a Cohere model", other.name()),
    })
}

/// Fetches `model`'s pinned files into a directory of its own under `scratch`.
pub(super) fn fetch(model: SpeechModel, scratch: &Path) -> Result<PathBuf> {
    let (base, digests) = release(model)?;
    let dir = scratch.join(model.name());
    fs::create_dir_all(&dir)?;
    for (name, sha256) in FILES.iter().zip(digests) {
        pinned(&format!("{base}/{name}"), sha256, &dir.join(name))?;
    }
    Ok(dir)
}

pub(super) fn is_cohere(dir: &Path) -> Result<bool> {
    Ok(json(&dir.join("config.json"))?["model_type"] == MODEL_TYPE)
}

pub(super) fn convert(dir: &Path, mut checkpoint: Checkpoint, origin: &Origin) -> Result<Graph> {
    let config = json(&dir.join("config.json"))?;
    let encoder = &config["encoder_config"];
    let decoder = &config["decoder_config"];
    check_supported(encoder, decoder)?;
    for prefix in UNUSED {
        checkpoint.drop_prefixed(prefix);
    }
    checkpoint.rename_prefix("encoder.pre_encode.conv.", "encoder.subsampling.layers.");
    checkpoint.rename_prefix("encoder.pre_encode.out.", "encoder.subsampling.linear.");
    let layers = number(encoder, &["num_hidden_layers"])?;
    let stages = number(encoder, &["subsampling_factor"])?.trailing_zeros() as usize - 1;
    let decoder_layers = number(decoder, &["num_hidden_layers"])?;
    let mut layout = Layout {
        names: Vec::new(),
        values: Vec::new(),
    };
    subsampling(&mut checkpoint, &mut layout, stages)?;
    for layer in 0..layers {
        encoder_block(&mut checkpoint, &mut layout, layer)?;
    }
    norm(
        &mut checkpoint,
        &mut layout,
        "encoder.final_norm",
        "encoder.norm",
    )?;
    linear(
        &mut checkpoint,
        &mut layout,
        &format!("{DECODER}encoder_bridge.weight"),
        "bridge.weight".into(),
    )?;
    let (shape, embedding) =
        checkpoint.take(&format!("{DECODER}embedding.token_embedding.weight"))?;
    layout.matrix("decoder.embedding".into(), shape[0], &embedding)?;
    for layer in 0..decoder_layers {
        decoder_layer(&mut checkpoint, &mut layout, layer)?;
    }
    norm(
        &mut checkpoint,
        &mut layout,
        &format!("{DECODER}final_norm"),
        "decoder.norm",
    )?;
    let leftover = checkpoint.leftover();
    ensure!(leftover.is_empty(), "unconverted tensors: {leftover:?}");
    let meta = meta(
        dir,
        &config,
        origin,
        layers,
        stages,
        decoder_layers,
        &layout,
    )?;
    Ok(Graph {
        meta: meta.into_iter().map(|(k, v)| (k.to_owned(), v)).collect(),
        values: layout.values,
        nodes: Vec::new(),
        inputs: Vec::new(),
        outputs: Vec::new(),
    })
}

fn check_supported(encoder: &Json, decoder: &Json) -> Result<()> {
    for part in [encoder, decoder] {
        ensure!(
            part["hidden_act"] == "silu",
            "only SiLU models are supported"
        );
        let rope = &part["rope_parameters"];
        ensure!(
            rope["rope_type"] == "default" && rope.get("partial_rotary_factor").is_none(),
            "only plain rotary positions are supported"
        );
    }
    ensure!(
        encoder["subsampling_act"].as_str().unwrap_or("silu") == "silu",
        "only SiLU subsampling is supported"
    );
    ensure!(
        number(encoder, &["subsampling_conv_kernel_size"])? == 3
            && number(encoder, &["subsampling_conv_stride"])? == 2,
        "only 3x3 stride-2 subsampling is supported"
    );
    ensure!(
        encoder["rms_norm_eps"] == decoder["rms_norm_eps"],
        "encoder and decoder norms differ"
    );
    Ok(())
}

/// The columns of several `[out, in]` weights side by side as one `[in, sum of outs]` matrix.
fn fused(
    checkpoint: &mut Checkpoint,
    layout: &mut Layout,
    from: &[String],
    to: &str,
) -> Result<()> {
    let mut parts = Vec::new();
    for name in from {
        let (shape, weight) = checkpoint.take(&format!("{name}.weight"))?;
        parts.push(transposed(&shape, &weight));
    }
    let depth = parts
        .first()
        .map(|(rows, _)| *rows)
        .context("nothing to fuse")?;
    ensure!(
        parts.iter().all(|(rows, _)| *rows == depth),
        "{to} parts differ in depth"
    );
    let mut data = Vec::new();
    for k in 0..depth {
        for (_, part) in &parts {
            let cols = part.len() / depth;
            data.extend_from_slice(&part[k * cols..(k + 1) * cols]);
        }
    }
    layout.matrix(format!("{to}.weight"), depth, &data)?;
    let biases: Vec<String> = from.iter().map(|name| format!("{name}.bias")).collect();
    if biases.iter().any(|bias| checkpoint.has(bias)) {
        let mut bias = Vec::new();
        for name in &biases {
            bias.extend(checkpoint.take(name)?.1);
        }
        layout.floats(format!("{to}.bias"), bias);
    }
    Ok(())
}

fn norm(checkpoint: &mut Checkpoint, layout: &mut Layout, from: &str, to: &str) -> Result<()> {
    let (_, weight) = checkpoint.take(&format!("{from}.weight"))?;
    layout.floats(format!("{to}.weight"), weight);
    Ok(())
}

fn swiglu(checkpoint: &mut Checkpoint, layout: &mut Layout, from: &str, to: &str) -> Result<()> {
    fused(
        checkpoint,
        layout,
        &[format!("{from}.gate_proj"), format!("{from}.up_proj")],
        &format!("{to}.gate_up"),
    )?;
    fused(
        checkpoint,
        layout,
        &[format!("{from}.down_proj")],
        &format!("{to}.down"),
    )
}

fn encoder_block(checkpoint: &mut Checkpoint, layout: &mut Layout, layer: usize) -> Result<()> {
    let from = |part: &str| format!("encoder.layers.{layer}.{part}");
    let to = |part: &str| format!("layers.{layer}.{part}");
    swiglu(
        checkpoint,
        layout,
        &from("feed_forward1"),
        &to("feed_forward1"),
    )?;
    swiglu(
        checkpoint,
        layout,
        &from("feed_forward2"),
        &to("feed_forward2"),
    )?;
    let attention =
        ["linear_q", "linear_k", "linear_v"].map(|part| from(&format!("self_attn.{part}")));
    fused(checkpoint, layout, &attention, &to("attention.qkv"))?;
    fused(
        checkpoint,
        layout,
        &[from("self_attn.linear_out")],
        &to("attention.output"),
    )?;
    for part in ["q_norm", "k_norm"] {
        norm(
            checkpoint,
            layout,
            &from(&format!("self_attn.{part}")),
            &to(&format!("attention.{part}")),
        )?;
    }
    fused(
        checkpoint,
        layout,
        &[from("conv.pointwise_conv1")],
        &to("conv.expand"),
    )?;
    depthwise(
        checkpoint,
        layout,
        &from("conv"),
        "batch_norm",
        &to("conv.depthwise"),
    )?;
    fused(
        checkpoint,
        layout,
        &[from("conv.pointwise_conv2")],
        &to("conv.project"),
    )?;
    for (source, target) in [
        ("norm_feed_forward1", "norm_feed_forward1"),
        ("norm_self_att", "norm_attention"),
        ("norm_conv", "norm_conv"),
        ("norm_feed_forward2", "norm_feed_forward2"),
    ] {
        norm(checkpoint, layout, &from(source), &to(target))?;
    }
    Ok(())
}

fn decoder_layer(checkpoint: &mut Checkpoint, layout: &mut Layout, layer: usize) -> Result<()> {
    let from = |part: &str| format!("{DECODER}layers.{layer}.{part}");
    let to = |part: &str| format!("decoder.layers.{layer}.{part}");
    let projections = |kind: &str, parts: &[&str]| -> Vec<String> {
        parts
            .iter()
            .map(|part| from(&format!("{kind}.{part}")))
            .collect()
    };
    fused(
        checkpoint,
        layout,
        &projections("self_attention", &["q_proj", "k_proj", "v_proj"]),
        &to("self.qkv"),
    )?;
    fused(
        checkpoint,
        layout,
        &projections("self_attention", &["o_proj"]),
        &to("self.output"),
    )?;
    fused(
        checkpoint,
        layout,
        &projections("cross_attention", &["q_proj"]),
        &to("cross.query"),
    )?;
    fused(
        checkpoint,
        layout,
        &projections("cross_attention", &["k_proj", "v_proj"]),
        &to("cross.key_value"),
    )?;
    fused(
        checkpoint,
        layout,
        &projections("cross_attention", &["o_proj"]),
        &to("cross.output"),
    )?;
    for (kind, short) in [("self_attention", "self"), ("cross_attention", "cross")] {
        for part in ["q_norm", "k_norm"] {
            norm(
                checkpoint,
                layout,
                &from(&format!("{kind}.{part}")),
                &to(&format!("{short}.{part}")),
            )?;
        }
    }
    for part in ["self_norm", "cross_norm", "ffn_norm"] {
        norm(checkpoint, layout, &from(part), &to(part))?;
    }
    swiglu(checkpoint, layout, &from("ffn"), &to("ffn"))
}

/// Every token the tokenizer knows, by its text.
fn token_ids(tokenizer: &Json) -> Result<HashMap<String, usize>> {
    let mut ids: HashMap<String, usize> = tokenizer["model"]["vocab"]
        .as_object()
        .context("vocab")?
        .iter()
        .filter_map(|(piece, id)| Some((piece.clone(), id.as_u64()? as usize)))
        .collect();
    for added in tokenizer["added_tokens"]
        .as_array()
        .context("added tokens")?
    {
        if let (Some(content), Some(id)) = (added["content"].as_str(), added["id"].as_u64()) {
            ids.insert(content.to_owned(), id as usize);
        }
    }
    Ok(ids)
}

/// The decoder prompt: the fixed tokens, then the id of each transcript mode and language.
struct Prompt {
    fixed: Vec<usize>,
    verbatim: usize,
    clean: usize,
    any_language: usize,
    languages: Vec<String>,
}

fn prompt(processor: &Json, ids: &HashMap<String, usize>) -> Result<Prompt> {
    let id = |token: &str| {
        ids.get(token)
            .copied()
            .with_context(|| format!("no token {token}"))
    };
    let template: Vec<&str> = processor["prompt_template"]
        .as_array()
        .context("prompt template")?
        .iter()
        .filter_map(Json::as_str)
        .collect();
    let (fixed, slots) = template.split_at(template.len().saturating_sub(2));
    ensure!(
        slots == ["<|{transcript_mode}|>", "<|{language}|>"],
        "the prompt does not end in the mode and the language"
    );
    let slots = &processor["prompt_slots"];
    let auto = slots["language"]["auto"]
        .as_str()
        .context("auto language")?;
    let languages = slots["language"]["values"]
        .as_array()
        .context("languages")?
        .iter()
        .filter_map(Json::as_str)
        .map(|code| Ok(format!("{code}:{}", id(&format!("<|{code}|>"))?)))
        .collect::<Result<_>>()?;
    Ok(Prompt {
        fixed: fixed.iter().map(|token| id(token)).collect::<Result<_>>()?,
        verbatim: id("<|verbatim|>")?,
        clean: id("<|clean|>")?,
        any_language: id(&format!("<|{auto}|>"))?,
        languages,
    })
}

fn meta(
    dir: &Path,
    config: &Json,
    origin: &Origin,
    layers: usize,
    stages: usize,
    decoder_layers: usize,
    layout: &Layout,
) -> Result<Vec<(&'static str, String)>> {
    let processor = json(&dir.join("processor_config.json"))?;
    let generation = json(&dir.join("generation_config.json"))?;
    let tokenizer = json(&dir.join("tokenizer.json"))?;
    let prompt = prompt(&processor, &token_ids(&tokenizer)?)?;
    ensure!(
        prompt.fixed.first() == Some(&number(config, &["decoder_start_token_id"])?),
        "the prompt does not start with the decoder start token"
    );
    let (encoder, decoder) = (&config["encoder_config"], &config["decoder_config"]);
    let features = &processor["feature_extractor"];
    let float = |at: &Json, key: &str| {
        at[key]
            .as_f64()
            .map(|v| v.to_string())
            .with_context(|| key.to_owned())
    };
    let theta = |at: &Json| float(&at["rope_parameters"], "rope_theta");
    let joined = |ids: &[usize]| {
        ids.iter()
            .map(usize::to_string)
            .collect::<Vec<_>>()
            .join(",")
    };
    Ok(vec![
        ("model", "cohere-asr".to_owned()),
        ("source", origin.source.to_owned()),
        ("license", origin.license.to_owned()),
        (
            "mel_bands",
            number(features, &["feature_size"])?.to_string(),
        ),
        ("n_fft", number(features, &["n_fft"])?.to_string()),
        ("win_length", number(features, &["win_length"])?.to_string()),
        ("hop_length", number(features, &["hop_length"])?.to_string()),
        ("preemphasis", float(features, "preemphasis")?),
        ("layers", layers.to_string()),
        (
            "heads",
            number(encoder, &["num_attention_heads"])?.to_string(),
        ),
        ("subsampling_stages", stages.to_string()),
        ("rms_eps", float(encoder, "rms_norm_eps")?),
        ("rope_theta", theta(encoder)?),
        ("decoder_layers", decoder_layers.to_string()),
        (
            "decoder_heads",
            number(decoder, &["num_attention_heads"])?.to_string(),
        ),
        (
            "decoder_kv_heads",
            number(decoder, &["num_key_value_heads"])?.to_string(),
        ),
        (
            "decoder_head_dim",
            number(decoder, &["head_dim"])?.to_string(),
        ),
        ("decoder_rope_theta", theta(decoder)?),
        (
            "max_length",
            number(&generation, &["max_length"])?.to_string(),
        ),
        ("eos", number(config, &["eos_token_id"])?.to_string()),
        ("prompt", joined(&prompt.fixed)),
        ("verbatim", prompt.verbatim.to_string()),
        ("clean", prompt.clean.to_string()),
        ("any_language", prompt.any_language.to_string()),
        ("languages", prompt.languages.join(",")),
        ("vocab", vocab(&dir.join("tokenizer.json"))?),
        ("tensors", layout.names.join("\n")),
    ])
}
